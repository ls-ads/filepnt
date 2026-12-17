//! Pause only registered model work dispatched through MCP. Each transition
//! appends one byte, so a rapid pause and resume still invalidates old batches.
//! Never keep a file handle open across model calls.
use anyhow::{Result, ensure};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

fn path() -> Result<PathBuf> {
    Ok(crate::folders::data_dir()?.join("mcp-model-controls"))
}

fn read(path: &Path) -> Result<(u64, bool)> {
    let mut file = match File::open(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((0, false)),
        other => other?,
    };
    state(&mut file)
}
fn state(file: &mut File) -> Result<(u64, bool)> {
    let len = file.metadata()?.len();
    if len == 0 {
        return Ok((0, false));
    }
    file.seek(SeekFrom::Start(len - 1))?;
    let mut value = [0u8; 1];
    file.read_exact(&mut value)?;
    ensure!(matches!(value[0], b'P' | b'U'), "invalid MCP model control");
    Ok((len, value[0] == b'P'))
}

fn change(path: &Path, pause: bool) -> Result<()> {
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .read(true)
        .open(path)?;
    file.lock()?;
    if state(&mut file)?.1 != pause {
        file.write_all(if pause { b"P" } else { b"U" })?;
        file.sync_data()?;
    }
    Ok(())
}

pub(crate) fn paused() -> Result<bool> {
    Ok(read(&path()?)?.1)
}

pub(crate) fn control(pause: bool) -> String {
    match path().and_then(|p| change(&p, pause)) {
        Ok(()) if pause => "MCP model work paused across this profile · U resumes new runs".into(),
        Ok(()) => "MCP model work enabled · P pauses across this profile".into(),
        Err(_) => "Cannot update MCP model control. Check the data directory.".into(),
    }
}

mod daily;

#[derive(Clone)]
pub(crate) struct Permit(Option<(PathBuf, u64)>);

impl Permit {
    pub(crate) fn start(actor: &str, model: &str) -> Result<Self> {
        if !actor.starts_with("mcp:") || model == crate::models::CALLER {
            return Ok(Self(None));
        }
        Self::open(path()?)
    }
    fn open(path: PathBuf) -> Result<Self> {
        let (epoch, paused) = read(&path)?;
        ensure!(
            !paused,
            "MCP model work paused by the person. Resume with U in the viewer."
        );
        Ok(Self(Some((path, epoch))))
    }
    pub(crate) fn stopped(&self) -> bool {
        self.0
            .as_ref()
            .is_some_and(|(path, epoch)| read(path).ok() != Some((*epoch, false)))
    }
    pub(crate) fn check(&self) -> Result<()> {
        ensure!(
            !self.stopped(),
            "MCP model work interrupted by a pause or unavailable controls. Check progress before retrying."
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resume_only_allows_new_runs() -> Result<()> {
        let path = std::env::temp_dir().join(format!(
            "filepnt-controls-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_nanos()
        ));
        let run = Permit::open(path.clone())?;
        change(&path, true)?;
        assert!(Permit::open(path.clone()).is_err());
        assert!(run.stopped());
        change(&path, false)?;
        assert!(run.stopped());
        let new = Permit::open(path.clone())?;
        change(&path, false)?;
        new.check()?;
        std::fs::remove_file(path)?;
        assert!(new.stopped());
        Ok(())
    }
}
