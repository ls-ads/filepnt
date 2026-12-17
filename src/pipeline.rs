//! Overlap prepared still-image requests. Only the coordinator reads files,
//! enforces permissions, validates results, or commits annotations.
use super::*;
use std::thread::JoinHandle;

pub(super) struct Target {
    pub file: i64,
    pub revision: String,
    pub held: Vec<&'static str>,
    pub private_root: Option<PathBuf>,
    pub cache_key: Option<String>,
}

struct Job {
    targets: Vec<Target>,
    response: JoinHandle<(Result<Value>, String, u64)>,
}

#[derive(Default)]
pub(super) struct Pipeline {
    jobs: Vec<Job>,
}

impl Drop for Pipeline {
    fn drop(&mut self) {
        for job in self.jobs.drain(..) {
            let _ = job.response.join();
        }
    }
}

impl Pipeline {
    pub fn submit(
        &mut self,
        client: &ModelClient,
        target: Target,
        prompt: String,
        jpeg: String,
        max_tokens: u32,
    ) -> Result<()> {
        if target.cache_key.is_some()
            && let Some(job) = self.jobs.iter_mut().find(|job| {
                let first = &job.targets[0];
                first.cache_key == target.cache_key && first.private_root == target.private_root
            })
        {
            job.targets.push(target);
            return Ok(());
        }
        let client = client.worker();
        let response = std::thread::Builder::new().spawn(move || {
            let result = client.complete_image(&prompt, &jpeg, max_tokens);
            (result, client.model_id(), client.tokens_used())
        })?;
        self.jobs.push(Job {
            targets: vec![target],
            response,
        });
        Ok(())
    }

    pub fn flush(
        &mut self,
        inv: &Inventory,
        actor: &str,
        batch: &BatchOptions,
        recipe: &str,
        results: &mut [Value],
        force: bool,
    ) -> u64 {
        if !force && self.jobs.len() < batch.concurrency as usize {
            return 0;
        }
        let mut total = 0;
        for job in self.jobs.drain(..) {
            let answer = job.response.join().ok();
            if let Some((_, _, tokens)) = &answer {
                total += *tokens;
            }
            for target in job.targets {
                let Some(slot) = results.iter_mut().find(|v| v["file_id"] == target.file) else {
                    continue;
                };
                let save = || -> Result<Value> {
                    let Some((Ok(response), model, _)) = &answer else {
                        bail!("vision request failed")
                    };
                    let (path, meta) = inv.indexed_path(target.file)?;
                    let path = Path::new(&path);
                    let mut privacy = annotations::Privacy::default();
                    ensure!(
                        privacy.file_root(&inv.root.join(path))? == target.private_root
                            && !inv.is_sensitive(path, &meta)?,
                        "file protection changed"
                    );
                    let mut update = batch.tasks.parse(response.clone())?;
                    update.replaceable = Some(target.held);
                    update.photo_recipe = Some(recipe.to_owned());
                    let saved = inv.merge_annotation(
                        target.file,
                        target.revision,
                        (model.clone(), &batch.options.model),
                        update,
                        actor,
                        target.private_root.is_some(),
                    )?;
                    if let Some(key) = target.cache_key
                        && saved["status"] == "recorded"
                    {
                        let store = inv.store_for(&mut privacy, path)?;
                        ensure!(store.is_private(), "private boundary changed");
                        store.execute("INSERT OR REPLACE INTO photo_inference(cache_key,model,result) VALUES(?1,?2,?3)",params![key,model,response.to_string()])?;
                    }
                    Ok(saved)
                };
                *slot=save().unwrap_or_else(|_|json!({"file_id":target.file,"status":"failed","error":"image request or validation failed"}));
            }
        }
        total
    }
}
