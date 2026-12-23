//! Explicit local model operations. Do not send query vectors or user text
//! to the event journal, MCP provider, or an embedding service.
use anyhow::{Context, Result};
use clap::Subcommand;
use leio_code::{
    code_encoder::{self, Encoder, Student},
    model::RepoIndex,
};
use serde_json::{Value, json};
use std::path::Path;

#[derive(Debug, Subcommand)]
pub enum Action {
    /// Fit from the current index and graph. Build any missing graph in memory.
    Fit {
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, value_enum, default_value = "b3")]
        student: Student,
    },
    /// Recover a held-out fifth of file pairs without modifying the saved encoder.
    Audit {
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value_t = 20261222)]
        split_seed: u64,
    },
    /// Check the model checksum and current index, then print training diagnostics.
    Inspect,
    /// Encode a task and find its nearest file centroids using cosine alone.
    Query {
        text: String,
        #[arg(long,default_value_t=5,value_parser=clap::value_parser!(u32).range(1..=40))]
        limit: u32,
    },
    /// Look up the embedding of an indexed program file by repository-relative path.
    File { path: String },
    /// Suggest unlinked neighbors using the separately trained graph vectors.
    Related {
        path: String,
        #[arg(long,default_value_t=5,value_parser=clap::value_parser!(u32).range(1..=40))]
        limit: u32,
    },
}

pub fn run(action: Action, index: &RepoIndex, root: &Path) -> Result<Value> {
    if let Action::Fit { seed, student } = action {
        return Ok(serde_json::to_value(code_encoder::fit(
            index, root, seed, student,
        )?)?);
    }
    if let Action::Audit { seed, split_seed } = action {
        return Ok(serde_json::to_value(code_encoder::audit(
            index, root, seed, split_seed,
        )?)?);
    }
    let encoder = if matches!(action, Action::Inspect) {
        Encoder::open(index, root)?
    } else {
        Encoder::ensure(index, root)?.0
    };
    let model = encoder.metadata();
    let id = encoder.model_id();
    Ok(match action {
        Action::Fit { .. } | Action::Audit { .. } => unreachable!(),
        Action::Inspect => {
            json!({"model":model,"model_id":id,"path":code_encoder::model_path(root)})
        }
        Action::Query { text, limit } => {
            if let Some(v) = encoder.query_vector(&text) {
                json!({"model":model,"model_id":id,"space":"retrieval","vector":v.as_slice(),"nearest":encoder.nearest(&v,limit as usize)})
            } else {
                json!({"model":model,"model_id":id,"space":"retrieval","vector":null,"nearest":[],"reason":"no encodable terms"})
            }
        }
        Action::Related { path, limit } => {
            let v = encoder
                .relation_vector(&path)
                .context("file is outside the fitted program corpus")?;
            let suggestions = encoder
                .related(&path, limit as usize)
                .context("unknown file")?;
            json!({"model":model,"model_id":id,"space":"relations","path":path,"vector":v.as_slice(),"suggestions":suggestions})
        }
        Action::File { path } => {
            let v = encoder
                .file_vector(&path)
                .context("file is outside the fitted program corpus")?;
            json!({"model":model,"model_id":id,"space":"retrieval","path":path,"vector":v.as_slice()})
        }
    })
}
