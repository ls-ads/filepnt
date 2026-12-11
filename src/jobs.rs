#[cfg(unix)]
use std::path::Path;
use std::{
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::inventory::{Inventory, path_key};

impl Inventory {
    pub fn install(&self, minutes: u32, actor: &str) -> Result<Value> {
        if !(1..=1440).contains(&minutes) {
            bail!("schedule must be 1 to 1440 minutes");
        }
        let _lock = self.writer_lock()?;
        let mut hash = blake3::Hasher::new();
        hash.update(&path_key(&self.database));
        hash.update(&[0]);
        hash.update(&self.root_key);
        let id = format!("filepnt-{}", &hash.finalize().to_hex()[..24]);
        let executable = std::env::current_exe()?;
        let executable = executable
            .to_str()
            .context("scheduler requires a UTF-8 executable path")?;
        let db = self
            .database
            .to_str()
            .context("scheduler requires a UTF-8 database path")?;
        let root = self
            .root
            .to_str()
            .context("scheduler requires a UTF-8 root path")?;
        let args = ["--db", db, "--root", root, "run-job", &id];
        if [executable, db, root]
            .iter()
            .any(|value| value.chars().any(char::is_control))
        {
            bail!("scheduler paths cannot contain control characters");
        }
        self.db.execute(
            "INSERT INTO jobs(id,root,cadence,status) VALUES (?1,?2,?3,'registering')
            ON CONFLICT(id) DO UPDATE SET cadence=excluded.cadence,status='registering'",
            params![id, self.root_key, minutes],
        )?;
        if let Err(err) = register(&id, executable, &args, minutes) {
            self.db.execute(
                "UPDATE jobs SET status='registration_failed' WHERE id=?1",
                [&id],
            )?;
            return Err(err);
        }
        self.db
            .execute("UPDATE jobs SET status='installed' WHERE id=?1", [&id])?;
        self.job_event(actor, "job_installed", &id, json!({"minutes":minutes}))?;
        Ok(json!({"id":id,"minutes":minutes,"status":"installed","mode":"observe"}))
    }

    pub fn jobs(&self) -> Result<Value> {
        let mut statement = self.db.prepare(
            "SELECT id,cadence,status,last_run,last_finished FROM jobs WHERE root=?1 ORDER BY id",
        )?;
        let jobs = statement.query_map([&self.root_key], |r| Ok(json!({
            "id":r.get::<_,String>(0)?,"minutes":r.get::<_,u32>(1)?,"status":r.get::<_,String>(2)?,
            "last_run":r.get::<_,Option<i64>>(3)?,"last_finished_unix":r.get::<_,Option<i64>>(4)?,
            "mode":"observe"
        })))?.collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!(jobs))
    }

    pub fn uninstall(&self, id: &str, actor: &str) -> Result<Value> {
        let _lock = self.writer_lock()?;
        let present: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM jobs WHERE root=?1 AND id=?2)",
            params![self.root_key, id],
            |r| r.get(0),
        )?;
        if present {
            unregister(id)?;
            let tx = self.db.unchecked_transaction()?;
            tx.execute("DELETE FROM job_files WHERE job=?1", [id])?;
            tx.execute(
                "DELETE FROM jobs WHERE root=?1 AND id=?2",
                params![self.root_key, id],
            )?;
            tx.commit()?;
            self.job_event(actor, "job_uninstalled", id, Value::Null)?;
        }
        Ok(json!({"id":id,"status":"removed"}))
    }

    pub fn run_job(&mut self, id: &str) -> Result<Value> {
        let _lock = match self.writer_lock() {
            Ok(lock) => lock,
            Err(error) => {
                let _ = self.job_event("scheduler", "job_overlap", id, Value::Null);
                return Err(error);
            }
        };
        let (minutes,last): (u32, Option<i64>) = self.db.query_row(
            "SELECT cadence,last_finished FROM jobs WHERE root=?1 AND id=?2 AND status='installed'",
            params![self.root_key,id],|r|Ok((r.get(0)?,r.get(1)?)),
        ).optional()?.context("job is not installed for this root")?;
        let now = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
        let interval = i64::from(minutes) * 60;
        if let Some(last) = last {
            let elapsed = now.saturating_sub(last);
            if elapsed >= interval.saturating_mul(2) {
                self.job_event(
                    "scheduler",
                    "job_gap",
                    id,
                    json!({"elapsed_seconds":elapsed}),
                )?;
            }
        }
        self.reconcile()?;
        let mut result = self.scan_locked("scheduler")?;
        let run = result["run_id"].as_i64().context("invalid scan ID")?;
        let tx = self.db.unchecked_transaction()?;
        tx.execute("INSERT INTO events(root,run,actor,kind,path,native_path,before,after)
            SELECT ?1,?2,'scheduler',CASE WHEN j.job IS NULL THEN 'job_added' ELSE 'job_modified' END,
            f.path,f.native_path,j.metadata,f.metadata
            FROM files f LEFT JOIN job_files j ON j.job=?3 AND j.native_path=f.native_path
            WHERE f.root=?1 AND (j.job IS NULL OR j.metadata<>f.metadata)",params![self.root_key,run,id])?;
        tx.execute("INSERT INTO events(root,run,actor,kind,path,native_path,before)
            SELECT ?1,?2,'scheduler','job_missing',j.path,j.native_path,j.metadata FROM job_files j
            WHERE j.job=?3 AND NOT EXISTS(SELECT 1 FROM files f WHERE f.root=?1 AND f.native_path=j.native_path)",
            params![self.root_key,run,id])?;
        let mut statement = tx.prepare(
            "SELECT kind,count(*) FROM events WHERE root=?1 AND run=?2
            AND kind IN ('job_added','job_modified','job_missing') GROUP BY kind",
        )?;
        let counts = statement
            .query_map(params![self.root_key, run], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
            })?
            .collect::<rusqlite::Result<std::collections::BTreeMap<_, _>>>()?;
        drop(statement);
        tx.execute("DELETE FROM job_files WHERE job=?1", [id])?;
        tx.execute(
            "INSERT INTO job_files SELECT ?1,native_path,path,metadata FROM files WHERE root=?2",
            params![id, self.root_key],
        )?;
        let finished = i64::try_from(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())?;
        tx.execute(
            "UPDATE jobs SET last_run=?1,last_finished=?2 WHERE id=?3",
            params![run, finished, id],
        )?;
        tx.commit()?;
        result["job_id"] = json!(id);
        result["changes"] = json!(counts);
        self.job_event("scheduler", "job_completed", id, result.clone())?;
        Ok(result)
    }

    fn job_event(&self, actor: &str, kind: &str, id: &str, detail: Value) -> Result<()> {
        self.db.execute(
            "INSERT INTO events(root,actor,kind,path,after) VALUES (?1,?2,?3,?4,?5)",
            params![self.root_key, actor, kind, id, detail.to_string()],
        )?;
        Ok(())
    }
}

fn execute(command: &mut Command) -> Result<()> {
    let result = command
        .output()
        .context("start platform scheduler command")?;
    if !result.status.success() {
        bail!(
            "scheduler command failed ({}): {}",
            result.status,
            String::from_utf8_lossy(&result.stderr).trim()
        );
    }
    Ok(())
}

#[cfg(windows)]
fn quoted(value: &str) -> String {
    let mut result = String::from("\"");
    let mut slashes = 0;
    for ch in value.chars() {
        if ch == '\\' {
            slashes += 1;
            continue;
        }
        if ch == '"' {
            slashes = slashes * 2 + 1;
        }
        result.extend(std::iter::repeat_n('\\', slashes));
        slashes = 0;
        result.push(ch);
    }
    result.extend(std::iter::repeat_n('\\', slashes * 2));
    result.push('"');
    result
}

#[cfg(windows)]
fn register(id: &str, executable: &str, args: &[&str], minutes: u32) -> Result<()> {
    let arguments = args
        .iter()
        .map(|arg| quoted(arg))
        .collect::<Vec<_>>()
        .join(" ");
    execute(Command::new("powershell.exe").args(["-NoProfile","-NonInteractive","-Command",
        "$ErrorActionPreference='Stop'; $user=[Security.Principal.WindowsIdentity]::GetCurrent().Name; $a=New-ScheduledTaskAction -Execute $env:FILEPNT_EXEC -Argument $env:FILEPNT_ARGS; $p=New-ScheduledTaskPrincipal -UserId $user -LogonType Interactive -RunLevel Limited; $t=New-ScheduledTaskTrigger -Once -At (Get-Date).AddMinutes([int]$env:FILEPNT_INTERVAL) -RepetitionInterval (New-TimeSpan -Minutes ([int]$env:FILEPNT_INTERVAL)); $s=New-ScheduledTaskSettingsSet -MultipleInstances IgnoreNew -StartWhenAvailable; Register-ScheduledTask -TaskName $env:FILEPNT_JOB -Action $a -Trigger $t -Principal $p -Settings $s -Force | Out-Null"])
        .env("FILEPNT_EXEC",executable).env("FILEPNT_ARGS",arguments)
        .env("FILEPNT_INTERVAL",minutes.to_string()).env("FILEPNT_JOB",id))
}

#[cfg(windows)]
fn unregister(id: &str) -> Result<()> {
    execute(Command::new("powershell.exe").args(["-NoProfile","-NonInteractive","-Command",
        "$ErrorActionPreference='Stop'; if (Get-ScheduledTask -TaskName $env:FILEPNT_JOB -ErrorAction SilentlyContinue) { Unregister-ScheduledTask -TaskName $env:FILEPNT_JOB -Confirm:$false }"])
        .env("FILEPNT_JOB",id))
}

#[cfg(target_os = "linux")]
fn unit_dir() -> Result<std::path::PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".config")))
        .context("cannot locate user systemd configuration")?;
    Ok(config.join("systemd/user"))
}

#[cfg(target_os = "linux")]
fn unit_arg(value: &str) -> String {
    format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
            .replace('$', "$$")
    )
}

#[cfg(target_os = "linux")]
fn register(id: &str, executable: &str, args: &[&str], minutes: u32) -> Result<()> {
    let dir = unit_dir()?;
    std::fs::create_dir_all(&dir)?;
    let command = std::iter::once(executable)
        .chain(args.iter().copied())
        .map(unit_arg)
        .collect::<Vec<_>>()
        .join(" ");
    std::fs::write(
        dir.join(format!("{id}.service")),
        format!("[Service]\nType=oneshot\nExecStart={command}\n"),
    )?;
    std::fs::write(
        dir.join(format!("{id}.timer")),
        format!(
            "[Timer]\nOnActiveSec={minutes}min\nOnUnitInactiveSec={minutes}min\n\n[Install]\nWantedBy=timers.target\n"
        ),
    )?;
    execute(Command::new("systemctl").args(["--user", "daemon-reload"]))?;
    let timer = format!("{id}.timer");
    execute(Command::new("systemctl").args(["--user", "enable", &timer]))?;
    execute(Command::new("systemctl").args(["--user", "restart", &timer]))
}

#[cfg(target_os = "linux")]
fn unregister(id: &str) -> Result<()> {
    let dir = unit_dir()?;
    if dir.join(format!("{id}.timer")).exists() {
        execute(Command::new("systemctl").args([
            "--user",
            "disable",
            "--now",
            &format!("{id}.timer"),
        ]))?;
    }
    remove_file(&dir.join(format!("{id}.timer")))?;
    remove_file(&dir.join(format!("{id}.service")))?;
    execute(Command::new("systemctl").args(["--user", "daemon-reload"]))
}

#[cfg(target_os = "macos")]
fn agent(id: &str) -> Result<(std::path::PathBuf, String)> {
    let home = std::env::var_os("HOME").context("cannot locate LaunchAgents")?;
    // getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    Ok((
        Path::new(&home)
            .join("Library/LaunchAgents")
            .join(format!("{id}.plist")),
        format!("gui/{uid}"),
    ))
}

#[cfg(target_os = "macos")]
fn register(id: &str, executable: &str, args: &[&str], minutes: u32) -> Result<()> {
    let (path, domain) = agent(id)?;
    let _ = Command::new("launchctl")
        .args(["bootout", &format!("{domain}/{id}")])
        .output();
    let arguments = std::iter::once(executable)
        .chain(args.iter().copied())
        .map(|arg| format!("<string>{}</string>", quick_xml::escape::escape(arg)))
        .collect::<String>();
    std::fs::create_dir_all(path.parent().context("invalid LaunchAgent path")?)?;
    std::fs::write(
        &path,
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict><key>Label</key><string>{id}</string><key>ProgramArguments</key><array>{arguments}</array><key>StartInterval</key><integer>{}</integer></dict></plist>",
            minutes * 60
        ),
    )?;
    execute(
        Command::new("launchctl")
            .args(["bootstrap", &domain])
            .arg(path),
    )
}

#[cfg(target_os = "macos")]
fn unregister(id: &str) -> Result<()> {
    let (path, domain) = agent(id)?;
    let label = format!("{domain}/{id}");
    if Command::new("launchctl")
        .args(["print", &label])
        .output()?
        .status
        .success()
    {
        execute(Command::new("launchctl").args(["bootout", &label]))?;
    }
    remove_file(&path)
}

#[cfg(unix)]
fn remove_file(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err.into()),
    }
}
