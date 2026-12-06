use crate::{engines::persistent_path, ssh::quote};
use anyhow::{Result, bail};
use std::{fs, io::Write, path::Path};
pub const MODEL_ALIAS: &str = "qwen3.8-27b";
pub const MODEL_DIR: &str = "/workspace/.gpu/models";
pub const DEPLOY_FILE: &str = "/workspace/.gpu/deployment.json";
#[derive(Clone)]
pub struct ModelPreset {
    pub files: Vec<ModelFile>,
}
impl ModelPreset {
    pub fn size(&self) -> u64 {
        self.files.iter().map(|file| file.size).sum()
    }
}
#[derive(Clone)]
pub struct ModelFile {
    pub file: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}
pub fn preset_aliases() -> [&'static str; 3] {
    ["nanbeige4.3-33b", MODEL_ALIAS, "qwen4-35b-a3b"]
}
pub fn preset(alias: &str) -> Option<ModelPreset> {
    let (repo, revision, files) = match alias {
        MODEL_ALIAS => (
            "unsloth/Qwen3.8-27B-GGUF",
            "4ca720788d1e01f1bff70c033e0d0028fd02e502",
            vec![(
                "Qwen3.8-27B-UD-Q4_K_M.gguf",
                "322e194ff79741c7baa497c240f677f54b201b0efab44ca8e50f122b39123482",
                16464440224,
            )],
        ),
        "nanbeige4.3-33b" => (
            "bartowski/Nanbeige_Nanbeige4.3-33B-GGUF",
            "9beb68421fdf7be095093a6888325fa2c83ddd38",
            vec![(
                "Nanbeige_Nanbeige4.3-33B-Q4_K_M.gguf",
                "2cef79855ca47ee6571e166db32a07089e34f3cf78e0397b262d124ddb814c37",
                20788825216,
            )],
        ),
        "qwen4-35b-a3b" => (
            "ggml-org/Qwen4-35B-A3B-GGUF",
            "d41263c4956a3c8eaec6b6f3b7139b0f82fb7f2e",
            vec![
                (
                    "Qwen4-35B-A3B-Q4_K_M-00001-of-00003.gguf",
                    "3541f3a49fa532033534566924d059f408365636fb0bb7e43743e3a1868e972c",
                    10948032,
                ),
                (
                    "Qwen4-35B-A3B-Q4_K_M-00002-of-00003.gguf",
                    "5adee87dac6970b651dae0221d822f8ffbe99f3dbd49b9f654c750ae091a0634",
                    27989660224,
                ),
                (
                    "Qwen4-35B-A3B-Q4_K_M-00003-of-00003.gguf",
                    "70d8ede707bb6c36bdd91c3d728b76378e61a991177cdcc7b65bee70dde5f5e7",
                    4897230240,
                ),
            ],
        ),
        _ => return None,
    };
    Some(ModelPreset {
        files: files
            .into_iter()
            .map(|(file, sha256, size)| ModelFile {
                file: file.into(),
                url: format!("https://huggingface.co/{repo}/resolve/{revision}/{file}"),
                sha256: sha256.into(),
                size,
            })
            .collect(),
    })
}
pub fn valid_model(alias: &str) -> Result<()> {
    if preset(alias).is_none() {
        bail!("supported models: {}", preset_aliases().join(", "));
    }
    Ok(())
}
pub fn list_models(out: &mut impl Write, volume: &Path, directory: &Path) -> Result<()> {
    let root = volume.canonicalize()?;
    let dir = persistent_path(&root, directory)?;
    let mut rows = Vec::new();
    for entry in walkdir::WalkDir::new(&dir)
        .sort_by_file_name()
        .follow_links(false)
    {
        let entry = entry?;
        if !entry.file_type().is_file()
            || !entry
                .file_name()
                .to_string_lossy()
                .to_lowercase()
                .ends_with(".gguf")
        {
            continue;
        }
        let managed = root.join(".gpu/models");
        let model = preset_aliases().into_iter().find_map(|alias| {
            let model = preset(alias).unwrap();
            model
                .files
                .iter()
                .any(|file| entry.path() == managed.join(&file.file))
                .then_some((alias, model))
        });
        if let Some((alias, model)) = model {
            if entry.path() == managed.join(&model.files[0].file) {
                let size = model.files.iter().try_fold(0_u64, |sum, file| {
                    let metadata = fs::symlink_metadata(managed.join(&file.file)).ok()?;
                    metadata.is_file().then_some(sum + metadata.len())
                });
                if let Some(size) = size {
                    rows.push((alias.into(), size as f64 / 1e9));
                }
            }
        } else {
            rows.push((
                quote(&entry.path().to_string_lossy()),
                entry.metadata()?.len() as f64 / 1e9,
            ));
        }
    }
    if rows.is_empty() {
        writeln!(out, "No GGUF models found in {}", dir.display())?;
        return Ok(());
    }
    let width = rows.iter().map(|r| r.0.len()).max().unwrap_or(0).max(13) + 2;
    writeln!(out, "{:<width$}SIZE (GB)", "DEPLOY TARGET")?;
    for (target, size) in rows {
        writeln!(out, "{target:<width$}{size:.2}")?;
    }
    writeln!(out, "\nDeploy with: fastgpu deploy <DEPLOY TARGET>")?;
    Ok(())
}
