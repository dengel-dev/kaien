//! Presentation preferences belong to the local operator. They never enter
//! the server config, a request body, an approval or a deployment receipt.
use anyhow::{ensure, Context, Result};
use clap::ValueEnum;
use std::io::{IsTerminal, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::{env, fs};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum View {
    Guided,
    Developer,
}

fn profile() -> Option<PathBuf> {
    let absolute = |key| {
        env::var_os(key)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    absolute("XDG_CONFIG_HOME")
        .or_else(|| absolute("HOME").map(|h| h.join(".config")))
        .map(|p| p.join("kaien/view"))
}

fn saved(path: &Path) -> Option<View> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 32 {
        return None;
    }
    View::from_str(fs::read_to_string(path).ok()?.trim(), false).ok()
}

fn persist(path: &Path, view: View) -> Result<()> {
    let dir = path.parent().context("No view profile directory")?;
    fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(".view-{}", uuid::Uuid::new_v4()));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = writeln!(f, "{}", view.name()).and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result.context("Cannot save the local Kaien view")
}

pub fn interactive() -> bool {
    std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal()
}

impl View {
    pub fn select(explicit: Option<Self>, guided_default: bool) -> Self {
        explicit
            .or_else(|| profile().and_then(|p| saved(&p)))
            .unwrap_or(if guided_default {
                Self::Guided
            } else {
                Self::Developer
            })
    }
    pub fn guided(self) -> bool {
        self == Self::Guided
    }
    fn name(self) -> &'static str {
        if self.guided() {
            "guided"
        } else {
            "developer"
        }
    }
    fn save(self) -> Result<()> {
        persist(
            &profile().context("Set HOME or XDG_CONFIG_HOME to an absolute directory")?,
            self,
        )
    }
    pub fn toggle(&mut self) -> Result<()> {
        *self = if self.guided() {
            Self::Developer
        } else {
            Self::Guided
        };
        self.save()
    }
    pub fn command(choice: Option<Self>) -> Result<()> {
        if let Some(view) = choice {
            view.save()?;
            println!("{}", view.name());
            return Ok(());
        }
        let default = crate::config::load_config()
            .map(|c| c.guided_by_default)
            .unwrap_or(true);
        let current = Self::select(None, default);
        if !interactive() {
            println!("{}", current.name());
            return Ok(());
        }
        eprintln!(
            "Current view is {}. Choose [g] Guided, [d] Developer or Enter to keep it.",
            current.name()
        );
        let mut input = String::new();
        std::io::stdin().read_line(&mut input)?;
        let choice = match input.trim().to_ascii_lowercase().as_str() {
            "g" | "guided" => Some(Self::Guided),
            "d" | "developer" => Some(Self::Developer),
            "" => None,
            _ => anyhow::bail!("Choose guided or developer"),
        };
        if let Some(next) = choice {
            next.save()?
        }
        println!("{}", choice.unwrap_or(current).name());
        Ok(())
    }
}

pub fn approve(prompt: &str) -> Result<()> {
    eprintln!("{prompt} [y/N]");
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    ensure!(
        matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes"),
        "Cancelled"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_valid_profile_controls_presentation() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("kaien/view");
        assert_eq!(saved(&path), None);
        persist(&path, View::Developer).unwrap();
        assert_eq!(saved(&path), Some(View::Developer));
        persist(&path, View::Guided).unwrap();
        assert_eq!(saved(&path), Some(View::Guided));
        fs::write(&path, "approve").unwrap();
        assert_eq!(saved(&path), None);
        assert!(View::select(Some(View::Guided), false).guided());
        assert!(!View::select(Some(View::Developer), true).guided());
    }
}
