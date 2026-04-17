mod codify;
mod fetch;
mod model;
mod prompt;
mod publish;
mod validate;

use anyhow::{Context, Result, bail};
use chrono::Utc;
use clap::{Parser, Subcommand};
use std::path::PathBuf;

use crate::model::Report;

#[derive(Parser, Debug)]
#[command(
    name = "arxiv-paper-lens",
    about = "Harvest today's arXiv papers via the official API → prompts → codified output → GitHub.",
    version
)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Run the full pipeline: fetch → analyze → codify → validate.
    Run {
        /// Target date (YYYY-MM-DD). Defaults to today in UTC; if today has no
        /// submissions yet (weekend/early UTC), falls back to the most recent
        /// submission day returned by the API.
        #[arg(long)]
        date: Option<String>,
        /// Output directory.
        #[arg(long = "out-dir", default_value = "out")]
        out_dir: PathBuf,
        /// Max concurrent detail fetches (currently unused — arXiv returns
        /// everything in a single API call — kept for CLI parity).
        #[arg(long, default_value_t = 4)]
        concurrency: usize,
        /// Comma-separated list of arXiv categories to harvest.
        #[arg(long, value_delimiter = ',', default_values_t = default_categories())]
        category: Vec<String>,
        /// Cap on number of papers (0 = no cap).
        #[arg(long, default_value_t = 0)]
        limit: usize,
    },
    /// Publish the output directory as a new public GitHub repo.
    Publish {
        /// Directory that is (or will become) the git repo.
        #[arg(long, default_value = ".")]
        repo_dir: PathBuf,
        /// Repository name on GitHub. Defaults to
        /// `arxiv-daily-YYYY-MM-DD` using today's UTC date.
        #[arg(long = "repo-name")]
        repo_name: Option<String>,
        /// Short repository description.
        #[arg(
            long,
            default_value = "arXiv daily papers harvested, prompted, and codified by arxiv-paper-lens."
        )]
        description: String,
    },
}

fn default_categories() -> Vec<String> {
    fetch::DEFAULT_CATEGORIES
        .iter()
        .map(|s| s.to_string())
        .collect()
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Run {
            date,
            out_dir,
            concurrency,
            category,
            limit,
        } => run_pipeline(date, out_dir, concurrency, category, limit).await,
        Cmd::Publish {
            repo_dir,
            repo_name,
            description,
        } => {
            let name = repo_name.unwrap_or_else(|| {
                format!("arxiv-daily-{}", Utc::now().format("%Y-%m-%d"))
            });
            let url = publish::publish_to_github(&repo_dir, &name, &description).await?;
            println!("published: {url}");
            Ok(())
        }
    }
}

async fn run_pipeline(
    date: Option<String>,
    out_dir: PathBuf,
    _concurrency: usize,
    categories: Vec<String>,
    limit: usize,
) -> Result<()> {
    let requested_date = date.clone();
    eprintln!(
        "[1/5] querying arXiv API for categories: {}",
        categories.join(", ")
    );
    let client = fetch::build_client()?;
    let (mut papers, effective_date) =
        fetch::fetch_papers(&client, &categories, requested_date.as_deref()).await?;

    // Dedup + sort by id for a stable snapshot.
    papers.sort_by(|a, b| a.id.cmp(&b.id));
    papers.dedup_by(|a, b| a.id == b.id);
    if limit > 0 && papers.len() > limit {
        papers.truncate(limit);
    }

    eprintln!(
        "[2/5] got {} papers for {} (requested={})",
        papers.len(),
        effective_date,
        requested_date.as_deref().unwrap_or("today")
    );
    if papers.is_empty() {
        bail!(
            "no papers found for {} — try a different date or widen --category",
            effective_date
        );
    }

    eprintln!("[3/5] building prompts");
    let prompt_papers: Vec<_> = papers.iter().map(prompt::build_prompt).collect();

    let report = Report {
        generated_at: Utc::now().to_rfc3339(),
        target_date: effective_date.clone(),
        total: prompt_papers.len(),
        papers: prompt_papers,
    };

    eprintln!("[4/5] codifying into {}", out_dir.display());
    codify::write_all(&out_dir, &report)
        .await
        .with_context(|| format!("codify into {}", out_dir.display()))?;

    eprintln!("[5/5] validating");
    let vr = validate::enforce(&report)?;
    eprint!("{}", vr.summary());
    eprintln!("ok: {} papers in {}", report.total, out_dir.display());
    Ok(())
}
