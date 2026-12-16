use crate::{
    SECOND,
    accounting::{Accounting, Flow},
};
use anyhow::{Context, Result, ensure};
use laminar_laminar::api::Stats;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub fn score(config: &str, profile: &str, metrics: &Value, bytes: u64) -> Result<Value> {
    let mut rules: BTreeMap<String, BTreeMap<String, f64>> = toml::from_str(config)?;
    let mut thresholds = rules
        .remove("default")
        .context("missing default thresholds")?;
    thresholds.extend(rules.remove(profile).unwrap_or_default());
    let mut missing = vec![];
    let mut sum = 0.;
    let mut gates = BTreeMap::new();
    for (key, metric, minimum) in [
        ("text_exactness", &metrics["settled_text_exactness"], true),
        ("time_to_exact_ms", &metrics["time_to_exact_ms"], false),
        ("p95_timeliness_ms", &metrics["p95_timeliness_ms"], false),
        ("freeze_fraction", &metrics["freezes"]["fraction"], false),
        ("delivered_fraction", &metrics["delivered_fraction"], true),
    ] {
        let limit = *thresholds
            .get(key)
            .with_context(|| format!("missing gate {key}"))?;
        ensure!(limit.is_finite() && limit >= 0., "invalid threshold {key}");
        let actual = metric.as_f64().filter(|_| limit > 0.);
        let violation = actual
            .map_or(0., |v| {
                if minimum {
                    1. - v / limit
                } else {
                    v / limit - 1.
                }
            })
            .max(0.);
        if limit > 0. && actual.is_none() {
            missing.push(key);
        }
        sum += violation;
        gates.insert(
            key,
            json!({"actual":actual,"limit":limit,"minimum":minimum,
            "violation":violation,"pass":actual.map(|_|violation==0.)}),
        );
    }
    Ok(json!({"gates":gates,"missing":missing,"pass":sum==0.,"score":[sum,bytes]}))
}

pub fn rates(counts: &Accounting, classes: &BTreeMap<usize, Stats>, end: u64) -> Result<Value> {
    let flow = &counts.flows[&Flow::Engine];
    let mut previous = BTreeMap::<String, u64>::new();
    let mut seconds = vec![];
    for (i, b) in flow.seconds.iter().enumerate() {
        let mut bytes = BTreeMap::new();
        if counts.udp {
            bytes.insert("udp".into(), b.ingress.payload);
        } else if let Some(stats) = classes.get(&i) {
            let cumulative: BTreeMap<String, u64> = serde_json::from_value(json!(stats))?;
            for (name, total) in cumulative {
                let prev = previous.insert(name.clone(), total).unwrap_or_default();
                let delta = total
                    .checked_sub(prev)
                    .context("non-monotone class stats")?;
                if delta > 0 {
                    bytes.insert(name, delta);
                }
            }
        }
        bytes.insert("headers".into(), b.ingress.wire - b.ingress.payload);
        ensure!(
            bytes.values().sum::<u64>() == b.ingress.wire,
            "class mismatch in second {i}"
        );
        let dt = end.saturating_sub(i as u64 * SECOND).min(SECOND);
        let factor = 0.008 * SECOND as f64 / if dt == 0 { SECOND } else { dt } as f64;
        let kbps: BTreeMap<_, _> = bytes.iter().map(|(k, v)| (k, *v as f64 * factor)).collect();
        seconds.push(json!({"bytes":bytes,"kbps":kbps,"total_kbps":b.ingress.wire as f64*factor}));
    }
    Ok(
        json!({"bytes":flow.ingress.wire,"kbps":flow.ingress.wire as f64*0.008*SECOND as f64/end as f64,"seconds":seconds}),
    )
}
