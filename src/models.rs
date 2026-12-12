use anyhow::{Result, bail};
pub const MODEL_ALIAS: &str = "qwen3.8-27b";
pub const MODEL_DIR: &str = "/home/gpu/data/llama.cpp-models";
pub const DEPLOY_FILE: &str = "/home/gpu/.gpu/deployment.json";
#[derive(Clone)]
pub struct ModelPreset {
    pub min_vram_gb: i64,
    pub files: Vec<ModelFile>,
}
#[derive(Clone)]
pub struct ModelFile {
    pub file: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}
pub fn preset_aliases() -> [&'static str; 2] {
    [MODEL_ALIAS, "qwen4-35b-a3b"]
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
        min_vram_gb: if alias == MODEL_ALIAS { 24 } else { 48 },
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
