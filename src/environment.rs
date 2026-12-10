use crate::{
    config::{App, atomic_file},
    process::{self, Terminal},
};
use anyhow::{Context, Result, bail};
use std::{
    collections::BTreeMap,
    fs,
    io::{IsTerminal, Write},
};
use tokio::process::Command;

const TEMPLATE: &str = "# Environment variables for new Pods. Edit with fastgpu venv.\n# One NAME=value per line. Values are literal; shell expansion is disabled.\n# HF_TOKEN=your_token\n";

pub fn parse_environment(data: &str) -> Result<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    for (index, line) in data.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").unwrap_or(line).trim_start();
        let invalid = || {
            anyhow::anyhow!(
                "invalid environment entry at line {}; use NAME=value",
                index + 1
            )
        };
        let (name, value) = line.split_once('=').ok_or_else(invalid)?;
        let name = name.trim();
        if name.is_empty()
            || !name
                .bytes()
                .enumerate()
                .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
        {
            return Err(invalid());
        }
        if [
            "PUBLIC_KEY",
            "GPU_WORKSPACE_ID",
            "RUNPOD_POD_ID",
            "HOME",
            "USER",
            "LOGNAME",
            "SHELL",
            "PWD",
            "OLDPWD",
            "SHLVL",
            "_",
        ]
        .contains(&name)
        {
            bail!(
                "reserved environment variable at line {}: {name}",
                index + 1
            );
        }
        let value = value.trim();
        let value = if value.starts_with(['\'', '"']) {
            if value.len() < 2 || !value.ends_with(value.chars().next().unwrap()) {
                return Err(invalid());
            }
            &value[1..value.len() - 1]
        } else {
            value
        };
        if value.contains(['\0', '\r']) {
            return Err(invalid());
        }
        values.insert(name.into(), value.into());
    }
    Ok(values)
}

impl App {
    pub fn environment(&self) -> Result<BTreeMap<String, String>> {
        let path = self.dir.join("pod.env");
        match fs::read_to_string(&path) {
            Ok(data) => parse_environment(&data)
                .with_context(|| format!("{}: edit with fastgpu venv", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn ensure_environment(&self) -> Result<()> {
        let path = self.dir.join("pod.env");
        if !path.try_exists()? {
            atomic_file(&path, TEMPLATE.as_bytes())?;
        }
        Ok(())
    }

    pub async fn edit_environment(&self) -> Result<()> {
        if crate::output::enabled() || !std::io::stdin().is_terminal() {
            return Err(crate::output::failure(
                "INVALID_ARGUMENT",
                2,
                "fastgpu venv requires an interactive terminal and cannot use --json",
            )
            .into());
        }
        self.ensure_environment()?;
        let path = self.dir.join("pod.env");
        let mut draft = tempfile::Builder::new()
            .prefix(".pod-env-")
            .suffix(".env")
            .tempfile_in(&self.dir)?;
        draft.write_all(&fs::read(&path)?)?;
        let _terminal = Terminal::save(true)?;
        process::run(
            Command::new("vim")
                .args([
                    "-u",
                    "NONE",
                    "-N",
                    "-n",
                    "-i",
                    "NONE",
                    "--cmd",
                    "set nobackup nowritebackup noundofile nomodeline",
                ])
                .arg(draft.path()),
            None,
            false,
            true,
        )
        .await?;
        let data = fs::read_to_string(draft.path())?;
        parse_environment(&data)?;
        atomic_file(&path, data.as_bytes())?;
        crate::output::outputln!(
            "Environment saved. Changes apply to the next Pod created by fastgpu up."
        );
        Ok(())
    }
}
