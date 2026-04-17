# arxiv-paper-lens

A single-binary Rust CLI that harvests today's latest papers directly from
the **official arXiv API**, deduplicates them, rewrites each paper as an
**AI-ready prompt**, codifies the results into machine-friendly artifacts
(JSON, Markdown, a per-paper prompt file, and a compilable Rust module),
and validates the output before you ship it.

A separate `publish` subcommand creates a public GitHub repository from the
results in one shot.

This project is an **arXiv-API variant of [hf-paper-lens](https://github.com/nktkt/hf-paper-lens)**.
Same pipeline, same CLI surface, same output layout — but the data source is
the arXiv Atom API instead of the Hugging Face daily-papers HTML page.

## Why

The Hugging Face daily feed is curated and tiny; the arXiv firehose is
authoritative but huge. `arxiv-paper-lens` lets you point the same
prompt / codify / validate pipeline at arXiv directly and filter by category.

Every run gives you:

- A deduplicated list of today's arXiv submissions in the chosen categories.
- A clean abstract per paper (straight from the `<summary>` field — no HTML
  scraping fragility).
- A prompt per paper that an LLM can consume directly.
- A machine-readable snapshot (JSON, Markdown, Rust source) you can diff,
  commit, or feed to a downstream tool.
- A validation gate so that silent scraper/API breakage fails the run.

## Features

- **Source of truth:** queries `http://export.arxiv.org/api/query` with
  `sortBy=submittedDate&sortOrder=descending`. No HTML scraping.
- **Category filter:** default is the ML / CS-research set
  `cs.CL, cs.LG, cs.AI, stat.ML`. Override with `--category cs.CV,cs.RO,…`.
- **Date fallback:** if today (UTC) has no submissions yet — e.g. on
  weekends, or before arXiv's daily cutoff — the pipeline falls back to the
  most recent submission day present in the API response and documents that
  date in `papers.md` and `papers.json`.
- **AI-ready prompts:** each paper becomes a templated prompt with a fixed
  5-step research-assistant task (summary, non-triviality, follow-up
  questions, falsification experiment, open-source artifacts).
- **Codified output:** JSON, Markdown, individual `prompts/<id>.txt` files,
  and a `papers.rs` Rust source module.
- **Validation:** the generated report is rejected if any paper has an empty
  title, suspiciously short prompt, missing URL, or fewer than 50 % of
  papers have real abstracts (API-regression guard).
- **One-shot publish:** `arxiv-paper-lens publish` runs
  `gh repo create --public --push`, giving you a public GitHub repo with the
  snapshot.

## Install

Requires Rust 1.75+ (2021 edition), plus `gh` and `git` for publishing.

```bash
git clone https://github.com/nktkt/arxiv-paper-lens.git
cd arxiv-paper-lens
cargo build --release
./target/release/arxiv-paper-lens --help
```

## Usage

### Run the full pipeline

```bash
arxiv-paper-lens run --out-dir out --concurrency 4
```

Options:

| Flag | Default | Meaning |
|---|---|---|
| `--date YYYY-MM-DD` | today (UTC) | Target submission date. Falls back to the most recent submission day if empty. |
| `--out-dir DIR` | `out` | Output directory. |
| `--concurrency N` | `4` | Reserved for CLI parity; arXiv returns everything in one call. |
| `--category LIST` | `cs.CL,cs.LG,cs.AI,stat.ML` | Comma-separated arXiv categories. |
| `--limit N` | `0` | Cap on papers (`0` = no cap). |

Output layout:

```
out/
├── papers.json           # structured snapshot (serde-friendly)
├── papers.md             # human-readable report with collapsible prompts
├── papers.rs             # compilable Rust module: `pub const PAPERS: &[Paper]`
└── prompts/
    ├── 2604.14228.txt    # one AI-ready prompt per paper
    └── ...
```

### Publish to GitHub

```bash
arxiv-paper-lens publish --repo-name arxiv-daily-2026-04-17
```

The default name is `arxiv-daily-YYYY-MM-DD` using today's UTC date. This
runs `git init`, commits everything in the current directory, then
`gh repo create <name> --public --source . --remote origin --push`.

## Prompt format

Every paper is rewritten into a prompt of the form:

```text
You are an AI research assistant. Read the paper below and help the user
understand, critique, and apply its ideas.

[Paper]
- Title: ...
- arXiv ID: ...
- Authors: ...
- Primary category: cs.CL (also: cs.LG)
- arXiv abstract: https://arxiv.org/abs/<id>
- arXiv PDF:     https://arxiv.org/pdf/<id>

Keywords: ...

[Abstract]
<cleaned abstract>

[Your task]
1. Summarize the paper in 3 bullet points (problem, method, result).
2. Explain why this result is non-trivial in one paragraph.
3. List 3 concrete follow-up questions a practitioner would ask.
4. Propose one experiment, with dataset and metric, that would falsify the
   core claim.
5. Extract any open-source artifacts (code, weights, datasets) the authors
   mention.

Be concise and specific; cite the source URLs above when quoting.
```

## Sample output

`papers.md` (excerpt):

```markdown
# arXiv Daily Papers — 2026-04-17

_Generated at 2026-04-17T12:34:56+00:00 · 37 papers_

| # | Paper | arXiv | Category |
|---:|---|---|---|
| 1 | **Attention Is All You Need, Again** | [2604.14228](https://arxiv.org/abs/2604.14228) | cs.CL |
| 2 | ...                                   | ...                                              | cs.LG |
```

`papers.json` (shape):

```json
{
  "generated_at": "2026-04-17T12:34:56+00:00",
  "target_date": "2026-04-17",
  "total": 37,
  "papers": [
    {
      "id": "2604.14228",
      "title": "Attention Is All You Need, Again",
      "prompt": "...",
      "keywords": ["attention", "transformer", "..."],
      "sources": {
        "primary_category": "cs.CL",
        "arxiv_abs": "https://arxiv.org/abs/2604.14228",
        "arxiv_pdf": "https://arxiv.org/pdf/2604.14228"
      }
    }
  ]
}
```

## Differences from hf-paper-lens

| Aspect | hf-paper-lens | arxiv-paper-lens |
|---|---|---|
| Source | HTML scrape of `huggingface.co/papers` | arXiv Atom API `export.arxiv.org/api/query` |
| Index fetch | Parse anchor hrefs | Single API call, filter by `<published>` |
| Detail fetch | One HTTP request per paper | Included in the same API response |
| Abstract | `og:description` / prose `<p>` | arXiv `<summary>` field (authoritative) |
| Authors | Anchor heuristics | `<author><name>` XML nodes |
| Upvotes | Scraped when present | Not available; stored as `Some(0)` |
| Filter | None — whatever HF lists | `--category cs.CL,cs.LG,...` |
| Fallback | Fails if page is empty | Falls back to most recent submission day |
| XML parser | `scraper` (HTML) | `quick-xml` (Atom) |
| Field name | `hf_url` | `primary_category` (arXiv category shown in prompt) |

## Validation rules

The pipeline fails loudly if:

- The report is empty.
- Any paper ID appears twice.
- Any title is blank.
- Any prompt is under 400 characters, is missing its own arXiv ID, or is
  missing the arXiv abstract URL.
- Fewer than 50 % of papers have real (non-placeholder) abstracts — a strong
  signal that the API response changed.

## Architecture

```
 arXiv API            prompt builder
 ──────────────  ──►  ──────────────   ──►  codify  ──►  validate
 export.arxiv…        model::PromptPaper        ↓
                                                out/{json,md,rs,prompts/}
```

- `src/fetch.rs`   — arXiv API call + Atom parsing (`quick-xml`).
- `src/prompt.rs`  — prompt + keyword construction.
- `src/codify.rs`  — serialises the report to four artifact types.
- `src/validate.rs`— post-codify sanity checks.
- `src/publish.rs` — wraps `git` and `gh`.

## License

MIT — see [LICENSE](LICENSE).
