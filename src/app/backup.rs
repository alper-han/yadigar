//! `yadigar backup` and `yadigar restore`, run beside the panel.

use std::path::PathBuf;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gio, glib};

use super::App;
use super::keys::Protection;
use crate::backup::{self, Reader};
use crate::normalize::MAX_ITEM;
use crate::password;

fn count(n: usize) -> String {
    format!("{n} favorite{}", if n == 1 { "" } else { "s" })
}

fn explain(error: std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::InvalidData | std::io::ErrorKind::UnexpectedEof => {
            "wrong password or damaged file".to_owned()
        }
        _ => error.to_string(),
    }
}

/// Slow work, with a panic as an error.
async fn work<T: Send + 'static>(
    work: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, String> {
    match gio::spawn_blocking(work).await {
        Ok(result) => result.map_err(explain),
        Err(_) => Err("internal error".to_owned()),
    }
}

/// The caller's standard input, up to its end.
async fn read_password(line: &gio::ApplicationCommandLine) -> Result<Vec<u8>, String> {
    let input = line.stdin().ok_or("no password")?;
    let mut password = Vec::new();
    loop {
        let bytes = input
            .read_bytes_future(password::MAX + 1, glib::Priority::DEFAULT)
            .await
            .map_err(|e| e.to_string())?;
        if bytes.is_empty() {
            break;
        }
        password.extend_from_slice(&bytes);
        if password.len() > password::MAX {
            return Err("password too long".to_owned());
        }
    }
    if password.is_empty() {
        return Err("no password".to_owned());
    }
    Ok(password)
}

impl App {
    /// Answer `line` later: reading, encrypting and writing take a while.
    pub(super) fn run_backup(
        self: &Rc<Self>,
        restore: bool,
        path: PathBuf,
        line: &gio::ApplicationCommandLine,
    ) {
        let (app, line) = (self.clone(), line.clone());
        glib::spawn_future_local(async move {
            let result = if restore {
                app.restore(path, &line).await
            } else {
                app.back_up(path, &line).await
            };
            let code = match result {
                Ok(text) => {
                    line.print_literal(&format!("{text}\n"));
                    glib::ExitCode::SUCCESS
                }
                Err(text) => {
                    line.printerr_literal(&format!("yadigar: {text}\n"));
                    glib::ExitCode::FAILURE
                }
            };
            line.set_exit_code(code);
            line.done();
        });
    }

    /// Neither command may miss favorites silently, or star for a session.
    fn all_favorites_known(&self) -> Result<(), String> {
        match self.protection() {
            Protection::Session => Err("favorites are kept for this session only".to_owned()),
            Protection::Pending | Protection::Hidden => {
                Err("some favorites wait for the keyring; unlock it and try again".to_owned())
            }
            _ => Ok(()),
        }
    }

    async fn back_up(
        &self,
        path: PathBuf,
        line: &gio::ApplicationCommandLine,
    ) -> Result<String, String> {
        self.all_favorites_known()?;
        let password = read_password(line).await?;
        self.all_favorites_known()?;
        if self.protection() == Protection::Lost {
            line.printerr_literal(
                "yadigar: warning: some saved favorites cannot be opened and are left out\n",
            );
        }
        let favorites = self.store.borrow().favorites();
        if favorites.is_empty() {
            return Err("no favorites to back up".to_owned());
        }
        let text = format!("Saved {} to {}", count(favorites.len()), path.display());
        work(move || backup::write(&path, &password, &favorites)).await?;
        Ok(text)
    }

    async fn restore(
        self: &Rc<Self>,
        path: PathBuf,
        line: &gio::ApplicationCommandLine,
    ) -> Result<String, String> {
        self.all_favorites_known()?;
        let password = read_password(line).await?;
        let reader = work(move || Reader::open(&path, &password)).await?;
        let (mut added, mut known) = (Vec::new(), 0);
        let result = self.add_all(reader, &mut added, &mut known).await;
        self.save_favorites().await;
        result?;
        let store = self.store.borrow();
        let kept = |key: &&String| store.get(key).is_some_and(|e| e.pinned);
        let failed = added.len() - added.iter().filter(kept).count();
        let mut text = format!("Restored {}", count(added.len() - failed));
        if known > 0 {
            let were = if known == 1 { "was" } else { "were" };
            text += &format!("; {known} {were} already there");
        }
        if failed > 0 {
            return Err(format!("{} could not be saved\n{text}", count(failed)));
        }
        Ok(text)
    }

    async fn add_all(
        self: &Rc<Self>,
        mut reader: Reader,
        added: &mut Vec<String>,
        known: &mut usize,
    ) -> Result<(), String> {
        let mut unsaved = 0;
        loop {
            let (rest, entry) = work(move || {
                let entry = reader.next()?;
                Ok((reader, entry))
            })
            .await?;
            reader = rest;
            let Some(entry) = entry else {
                return Ok(());
            };
            // The keyring or the settings may have changed meanwhile.
            self.all_favorites_known()?;
            let (key, size) = (entry.key.clone(), entry.size());
            let new = self.store.borrow_mut().restore(entry).map_err(explain)?;
            if new {
                added.push(key);
                unsaved += size;
            } else {
                *known += 1;
            }
            // Large favorites stay in memory until they are saved.
            if unsaved >= MAX_ITEM {
                self.save_favorites().await;
                unsaved = 0;
            }
        }
    }

    /// Wait until every change is on disk or was undone.
    async fn save_favorites(self: &Rc<Self>) {
        loop {
            let job = self.store.borrow().save();
            let Some(job) = job else {
                break;
            };
            let _ = job.await;
            self.store.borrow_mut().settle();
        }
        self.favorites_changed();
    }
}
