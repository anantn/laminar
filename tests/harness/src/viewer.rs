//! Render from the deterministic JSON alone. Local pages require no fetch().
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs,
    path::{Path, PathBuf},
};

fn read(path: &Path) -> Result<Value> {
    Ok(serde_json::from_slice(
        &fs::read(path).with_context(|| path.display().to_string())?,
    )?)
}
fn html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
fn embed(v: &Value) -> String {
    v.to_string().replace('<', "\\u003c")
}
// Preserve the video choice on render, even if a previous invocation left
// a movie in a directory later used for scoring only.
fn has_movie(dir: &Path) -> bool {
    dir.join("comparison.mp4").is_file()
        && fs::read_to_string(dir.join("report.html"))
            .map(|body| body.contains("<video "))
            .unwrap_or(true)
}
fn page(template: &str, data: &Value) -> String {
    template
        .replace("/*STYLE*/", include_str!("viewer.css"))
        .replace("/*DATA*/", &embed(data))
}
pub fn report(out: &Path, r: &Value, video: bool) -> Result<()> {
    let timeline: Vec<_> = r["timeline"]
        .as_array()
        .context("missing timeline")?
        .iter()
        .map(|p| {
            json!([
                p["at_ns"],
                p["timeliness_ms"],
                p["current_text_exactness"],
                p["text"]["ssim"],
                p["frame"]["ssim"],
                p["frame"]["psnr_db"],
                p["settled"]
            ])
        })
        .collect();
    let mut metrics = r["metrics"].clone();
    metrics
        .as_object_mut()
        .context("missing metrics")?
        .remove("changes");
    let reference = read(&out.join("reference.json"))
        .ok()
        .filter(|v| v["run_id"].is_string() && v["run_id"] == r["run_id"]);
    let data = json!({"reference":reference,"inputs":r["inputs"],"metrics":metrics,"evaluation":r["evaluation"],"rates":r["rates"],
        "timeline":timeline,"shots":r["inspector"],"width":r["source"]["width"],"height":r["source"]["height"]});
    let movie = if video {
        r#"<video id="movie" src="comparison.mp4" controls playsinline muted preload="metadata"></video>"#
    } else {
        ""
    };
    let body = include_str!("report.html").replace("<!--MOVIE-->", movie);
    fs::write(out.join("report.html"), page(&body, &data))?;
    Ok(())
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct Cell {
    engine: String,
    source: String,
    profile: String,
    seed: u64,
    id: String,
    score: (f64, u64),
    kbps: f64,
    pass: bool,
    video: bool,
    #[serde(default)]
    after_startup_ns: Option<u64>,
}
impl Cell {
    fn parse(r: &Value, video: bool) -> Result<Self> {
        let i = &r["inputs"];
        let cell = Self {
            engine: serde_json::from_value(i["engine"].clone())?,
            source: serde_json::from_value(i["source"].clone())?,
            profile: serde_json::from_value(i["profile"].clone())?,
            seed: serde_json::from_value(i["seed"].clone())?,
            id: serde_json::from_value(r["run_id"].clone())?,
            score: serde_json::from_value(r["evaluation"]["score"].clone())?,
            kbps: r["rates"]["down"]["kbps"]
                .as_f64()
                .context("missing rate")?
                + r["rates"]["up"]["kbps"].as_f64().context("missing rate")?,
            pass: r["evaluation"]["pass"].as_bool().context("missing gates")?,
            video,
            after_startup_ns: r["inspector"]
                .as_array()
                .and_then(|shots| {
                    shots.iter().find(|s| {
                        s["reasons"]
                            .as_array()
                            .is_some_and(|why| why.iter().any(|v| v == "worst after startup"))
                    })
                })
                .and_then(|shot| shot["at_ns"].as_u64()),
        };
        ensure!(
            cell.id.len() == 64 && cell.id.bytes().all(|c| c.is_ascii_hexdigit()),
            "invalid run id"
        );
        Ok(cell)
    }
    fn key(&self) -> (&str, &str, &str, u64) {
        (&self.engine, &self.source, &self.profile, self.seed)
    }
}

fn aggregate(cells: &[Cell]) -> Vec<Value> {
    let mut result = vec![];
    for group in cells
        .chunk_by(|a, b| a.engine == b.engine && a.source == b.source && a.profile == b.profile)
    {
        let first = &group[0];
        let n = group.len() as f64;
        let mean = (
            group.iter().map(|c| c.score.0).sum::<f64>() / n,
            group.iter().map(|c| c.score.1 as f64).sum::<f64>() / n,
        );
        let worst = group
            .iter()
            .max_by(|a, b| a.score.partial_cmp(&b.score).unwrap())
            .unwrap();
        result.push(
            json!({"source":first.source,"engine":first.engine,"profile":first.profile,
            "mean":mean,"worst":worst.score,"worst_seed":worst.seed,"count":group.len()}),
        );
    }
    result
}

pub fn index(out: &Path, dirs: Vec<PathBuf>) -> Result<()> {
    let mut cells = vec![];
    for dir in dirs {
        let r = read(&dir.join("report.json"))?;
        let video = has_movie(&dir);
        let c = Cell::parse(&r, video)?;
        ensure!(out.join(&c.id) == dir, "wrong cell directory");
        cells.push(c);
    }
    cells.sort_by(|a, b| a.key().cmp(&b.key()));
    let data = json!({"cells":cells,"aggregates":aggregate(&cells)});
    fs::write(out.join("matrix.json"), serde_json::to_vec_pretty(&data)?)?;
    let mut grid = String::new();
    for group in cells.chunk_by(|a, b| a.engine == b.engine) {
        let mut profiles: Vec<_> = group
            .iter()
            .map(|c| &c.profile)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        profiles.sort_by_key(|p| {
            ["lan", "wifi", "cell-good", "cell-choppy", "cell-severe"]
                .iter()
                .position(|s| s == p)
                .unwrap_or(5)
        });
        write!(
            grid,
            "<h2>{}</h2><div class=scroll><table><thead><tr><th>Workload</th>",
            html(&group[0].engine)
        )?;
        for p in &profiles {
            write!(grid, "<th>{}</th>", html(p))?;
        }
        grid.push_str("</tr></thead><tbody>");
        for row in group.chunk_by(|a, b| a.source == b.source) {
            let source = row[0].source.rsplit('/').next().unwrap();
            write!(grid, "<tr><th>{}</th>", html(source))?;
            for p in &profiles {
                grid.push_str("<td>");
                for c in row.iter().filter(|c| c.profile == **p) {
                    let (class, status) = if c.pass {
                        ("ok", "Pass")
                    } else {
                        ("bad", "Fail")
                    };
                    write!(
                        grid,
                        r#"<a class="cell" href="{id}/report.html"><img loading="lazy" src="{id}/worst.png" alt="Worst difference"><span><b>{:.1}</b> kbps<br>Seed {} · <strong class="{class}">{status}</strong><br>V {:.4}</span></a>"#,
                        c.kbps,
                        c.seed,
                        c.score.0,
                        id = c.id
                    )?;
                }
                grid.push_str("</td>");
            }
            grid.push_str("</tr>");
        }
        grid.push_str("</tbody></table></div>");
    }
    let body = include_str!("index.html").replace("<!--GRID-->", &grid);
    fs::write(out.join("index.html"), page(&body, &data))?;
    Ok(())
}

// Rebuild a static viewer after presentation changes, without replaying engines.
pub fn render(out: &Path) -> Result<()> {
    if out.join("report.json").exists() {
        return report(out, &read(&out.join("report.json"))?, has_movie(out));
    }
    let dirs = fs::read_dir(out)?
        .map(|e| e.map(|v| v.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    let dirs: Vec<_> = dirs
        .into_iter()
        .filter(|p| p.join("report.json").is_file())
        .collect();
    ensure!(!dirs.is_empty(), "no cell reports");
    for p in &dirs {
        render(p)?;
    }
    index(out, dirs)
}

fn load(path: &Path) -> Result<Vec<Cell>> {
    let file = if path.is_file() {
        path.to_owned()
    } else if path.join("matrix.json").exists() {
        path.join("matrix.json")
    } else {
        path.join("report.json")
    };
    let v = read(&file)?;
    if let Some(c) = v.get("cells") {
        Ok(serde_json::from_value(c.clone())?)
    } else {
        Ok(vec![Cell::parse(&v, false)?])
    }
}

pub fn compare(a: &Path, b: &Path) -> Result<String> {
    let (left, right) = (load(a)?, load(b)?);
    let single = |v: &[Cell]| v.iter().all(|c| c.engine == v[0].engine);
    let cross = single(&left) && single(&right);
    let mut table = BTreeMap::new();
    for (side, list) in [&left, &right].into_iter().enumerate() {
        for c in list {
            let key = (
                if cross { "" } else { c.engine.as_str() },
                &c.source,
                &c.profile,
                c.seed,
            );
            let entry = table.entry(key).or_insert([None, None]);
            ensure!(entry[side].replace(c).is_none(), "ambiguous cell");
        }
    }
    let mut text =
        String::from("engine\tsource\tprofile\tseed\tΔ violation\tΔ bytes\tΔ kbps\tresult\n");
    for ((_, source, profile, seed), pair) in table {
        match pair {
            [Some(x), Some(y)] => {
                let status = if y.score > x.score {
                    "REGRESSION"
                } else if y.score < x.score {
                    "better"
                } else {
                    "same"
                };
                writeln!(
                    text,
                    "{}→{}\t{source}\t{profile}\t{seed}\t{:+.6}\t{:+}\t{:+.2}\t{status}",
                    x.engine,
                    y.engine,
                    y.score.0 - x.score.0,
                    y.score.1 as i128 - x.score.1 as i128,
                    y.kbps - x.kbps
                )?;
            }
            _ => writeln!(
                text,
                "{}\t{source}\t{profile}\t{seed}\t–\t–\t–\t{}",
                pair[0].or(pair[1]).unwrap().engine,
                if pair[0].is_some() {
                    "missing B"
                } else {
                    "missing A"
                }
            )?,
        }
    }
    Ok(text)
}
