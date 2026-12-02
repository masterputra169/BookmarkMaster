//! Automatic AI clustering (discovery of categories) using OpenRouter embeddings + spherical k-means++.

use std::sync::Arc;

use anyhow::Result;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::ai::{AiClient, ContentPart};
use crate::db::{normalize_category, ClusterInput, Db};
use crate::metrics::{ClusterProgress, Metrics};
use crate::model::Level;
use crate::settings::Settings;

const EMBED_DIMS: u32 = 256;

#[derive(Debug, Clone)]
pub struct ClusterSummary {
    pub items_clustered: usize,
    pub categories_created: usize,
}

pub async fn run_auto_clustering(
    db: &Arc<Db>,
    metrics: &Arc<Metrics>,
    client: &AiClient,
    settings: &Settings,
    forced_k: Option<usize>,
) -> Result<ClusterSummary> {
    metrics.set_cluster(ClusterProgress {
        running: true,
        phase: "Mengambil data klasifikasi...".into(),
        done: 0,
        total: 0,
        last_error: None,
    });

    let mut inputs = db.cluster_inputs();
    if inputs.len() < 4 {
        let msg = "Minimal 4 bookmark yang sudah diklasifikasi diperlukan untuk clustering otomatis.";
        metrics.set_cluster(ClusterProgress {
            running: false,
            phase: String::new(),
            done: 0,
            total: inputs.len(),
            last_error: Some(msg.into()),
        });
        anyhow::bail!(msg);
    }

    // Step 1: Compute missing embeddings via OpenRouter `/embeddings`
    let missing_idx: Vec<usize> = inputs
        .iter()
        .enumerate()
        .filter(|(_, x)| x.embedding.is_none())
        .map(|(i, _)| i)
        .collect();

    if !missing_idx.is_empty() {
        let total = missing_idx.len();
        metrics.set_cluster(ClusterProgress {
            running: true,
            phase: format!("Membuat embedding ({total} item)..."),
            done: 0,
            total,
            last_error: None,
        });
        let mut done = 0usize;
        for chunk in missing_idx.chunks(50) {
            let texts: Vec<String> = chunk.iter().map(|&i| inputs[i].text.clone()).collect();
            let (vecs, usage) = client
                .embed_batch(&settings.embedding_model, &texts, EMBED_DIMS)
                .await
                .map_err(|e| anyhow::anyhow!("Embedding gagal: {e}"))?;
            let cost = usage.reported_cost_usd.unwrap_or(0.0);
            db.record_usage(&settings.embedding_model, "embed", usage.prompt_tokens, 0, cost);
            metrics.record_session_usage(usage.prompt_tokens, 0, cost);

            for (&idx, mut v) in chunk.iter().zip(vecs.into_iter()) {
                l2_normalize(&mut v);
                db.set_embedding(inputs[idx].item_id, &v);
                inputs[idx].embedding = Some(v);
            }
            done += chunk.len();
            metrics.set_cluster(ClusterProgress {
                running: true,
                phase: format!("Membuat embedding ({done}/{total})..."),
                done,
                total,
                last_error: None,
            });
        }
    }

    // Normalize vector dimension (in case user switched embedding models with different dim)
    let dim = inputs
        .iter()
        .filter_map(|x| x.embedding.as_ref().map(|v| v.len()))
        .max()
        .unwrap_or(EMBED_DIMS as usize);

    let vectors: Vec<Vec<f32>> = inputs
        .iter()
        .map(|x| {
            let mut v = x.embedding.clone().unwrap_or_else(|| vec![0.0; dim]);
            v.resize(dim, 0.0);
            l2_normalize(&mut v);
            v
        })
        .collect();

    // Step 2: Spherical k-means++ with automatic k selection
    let n = vectors.len();
    metrics.set_cluster(ClusterProgress {
        running: true,
        phase: "Menjalankan spherical k-means++...".into(),
        done: 0,
        total: n,
        last_error: None,
    });

    let (k, labels, centroids) = choose_and_cluster(&vectors, forced_k);

    // Step 3: Name clusters via OpenRouter using representative items (closest to centroid)
    metrics.set_cluster(ClusterProgress {
        running: true,
        phase: format!("Menamai {k} klaster dengan AI..."),
        done: 0,
        total: k,
        last_error: None,
    });

    let mut prompt = format!(
        "Berikut adalah {k} kelompok (klaster) bookmark hasil pengelompokan otomatis. \
Untuk setiap klaster, berikan nama kategori yang singkat (1-3 kata), jelas, berbeda satu sama lain, dan deskripsi 1 kalimat dalam bahasa {}.\n\n",
        settings.output_language
    );

    let mut cluster_members: Vec<Vec<usize>> = vec![Vec::new(); k];
    for (idx, &cid) in labels.iter().enumerate() {
        cluster_members[cid].push(idx);
    }

    for cid in 0..k {
        let members = &mut cluster_members[cid];
        members.sort_by(|&a, &b| {
            let sa = dot(&vectors[a], &centroids[cid]);
            let sb = dot(&vectors[b], &centroids[cid]);
            sb.total_cmp(&sa)
        });
        prompt.push_str(&format!("=== Klaster {cid} ({} item) ===\n", members.len()));
        for &m_idx in members.iter().take(8) {
            let inp: &ClusterInput = &inputs[m_idx];
            let summary: String = inp.summary.chars().take(140).collect();
            prompt.push_str(&format!("- [{}] {}\n", inp.category, summary));
        }
        prompt.push('\n');
    }

    let schema = json!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "clusters": {
                "type": "array",
                "items": {
                    "type": "object",
                    "additionalProperties": false,
                    "properties": {
                        "cluster_id": { "type": "integer" },
                        "name": { "type": "string" },
                        "description": { "type": "string" }
                    },
                    "required": ["cluster_id", "name", "description"]
                }
            }
        },
        "required": ["clusters"]
    });

    let naming_model = client.resolve_model(&settings.model);
    let (val, _, usage) = client
        .chat_json(
            &naming_model,
            "Anda ahli taksonomi konten. Beri nama kategori yang ringkas, konsisten, dan tidak tumpang tindih.",
            &[ContentPart::Text(prompt)],
            "cluster_taxonomy",
            &schema,
        )
        .await
        .map_err(|e| anyhow::anyhow!("Penamaan klaster gagal: {e}"))?;

    let cost = usage.reported_cost_usd.unwrap_or_else(|| {
        (usage.prompt_tokens as f64 / 1_000_000.0) * settings.price_input_per_m
            + (usage.output_tokens as f64 / 1_000_000.0) * settings.price_output_per_m
    });
    db.record_usage(
        &client.label_model(&naming_model),
        "cluster",
        usage.prompt_tokens,
        usage.output_tokens,
        cost,
    );
    metrics.record_session_usage(usage.prompt_tokens, usage.output_tokens, cost);

    let named = parse_cluster_names(&val, k);
    let mut assignments: Vec<(i64, String)> = Vec::with_capacity(n);
    for (idx, &cid) in labels.iter().enumerate() {
        let name = named
            .get(cid)
            .map(|(n, _)| n.clone())
            .unwrap_or_else(|| format!("Klaster {}", cid + 1));
        assignments.push((inputs[idx].item_id, name));
    }

    db.apply_clusters(&named, &assignments)?;
    db.log(
        Level::Info,
        None,
        "cluster",
        &format!("Auto-clustering selesai: {n} bookmark dikelompokkan ke {} kategori.", named.len()),
    );
    metrics.set_cluster(ClusterProgress {
        running: false,
        phase: "Selesai".into(),
        done: n,
        total: n,
        last_error: None,
    });

    Ok(ClusterSummary {
        items_clustered: n,
        categories_created: named.len(),
    })
}

#[derive(Deserialize)]
struct NamedCluster {
    cluster_id: usize,
    name: String,
    description: String,
}

fn parse_cluster_names(v: &Value, k: usize) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = (0..k)
        .map(|i| (format!("Topik {}", i + 1), String::new()))
        .collect();
    if let Some(arr) = v["clusters"].as_array() {
        for item in arr {
            if let Ok(nc) = serde_json::from_value::<NamedCluster>(item.clone()) {
                if nc.cluster_id < k {
                    out[nc.cluster_id] = (normalize_category(&nc.name), nc.description.trim().to_string());
                }
            }
        }
    }
    out
}

pub fn choose_and_cluster(vectors: &[Vec<f32>], forced_k: Option<usize>) -> (usize, Vec<usize>, Vec<Vec<f32>>) {
    let n = vectors.len();
    if let Some(fk) = forced_k {
        let k = fk.clamp(2, n.min(24));
        let (labels, centroids) = spherical_kmeans(vectors, k, 42);
        return (k, labels, centroids);
    }

    let min_k = 2usize.min(n);
    let max_k = ((n as f64 / 2.0).sqrt().ceil() as usize + 3).clamp(min_k, n.min(16));
    let mut best_score = f32::NEG_INFINITY;
    let mut best: Option<(usize, Vec<usize>, Vec<Vec<f32>>)> = None;

    for k in min_k..=max_k {
        let (labels, centroids) = spherical_kmeans(vectors, k, 42 + k as u64);
        let score = silhouette_cosine(vectors, &labels, k);
        if score > best_score {
            best_score = score;
            best = Some((k, labels, centroids));
        }
    }
    best.unwrap_or_else(|| {
        let (l, c) = spherical_kmeans(vectors, min_k, 42);
        (min_k, l, c)
    })
}

pub fn spherical_kmeans(vectors: &[Vec<f32>], k: usize, seed: u64) -> (Vec<usize>, Vec<Vec<f32>>) {
    let n = vectors.len();
    let d = vectors.first().map(|v| v.len()).unwrap_or(0);
    let k = k.clamp(1, n.max(1));
    if n == 0 || d == 0 {
        return (vec![], vec![]);
    }

    let mut rng = XorShift64(seed.max(1));
    let mut centroids: Vec<Vec<f32>> = Vec::with_capacity(k);
    centroids.push(vectors[(rng.next() as usize) % n].clone());

    let mut dists = vec![1.0f32; n];
    while centroids.len() < k {
        let mut total = 0.0f64;
        for (i, v) in vectors.iter().enumerate() {
            let max_sim = centroids
                .iter()
                .map(|c| dot(v, c))
                .fold(f32::NEG_INFINITY, f32::max);
            let dist = (1.0 - max_sim).max(0.0);
            let sq = dist * dist;
            dists[i] = sq;
            total += sq as f64;
        }
        let chosen = if total <= 1e-9 {
            (rng.next() as usize) % n
        } else {
            let mut r = rng.next_f64() * total;
            let mut idx = n - 1;
            for (i, &w) in dists.iter().enumerate() {
                r -= w as f64;
                if r <= 0.0 {
                    idx = i;
                    break;
                }
            }
            idx
        };
        centroids.push(vectors[chosen].clone());
    }

    let mut labels = vec![0usize; n];
    for _iter in 0..40 {
        let mut changed = false;
        for (i, v) in vectors.iter().enumerate() {
            let mut best_c = 0;
            let mut best_sim = f32::NEG_INFINITY;
            for (ci, c) in centroids.iter().enumerate() {
                let s = dot(v, c);
                if s > best_sim {
                    best_sim = s;
                    best_c = ci;
                }
            }
            if labels[i] != best_c {
                labels[i] = best_c;
                changed = true;
            }
        }
        let mut sums = vec![vec![0.0f32; d]; k];
        let mut counts = vec![0usize; k];
        for (i, &c) in labels.iter().enumerate() {
            counts[c] += 1;
            for j in 0..d {
                sums[c][j] += vectors[i][j];
            }
        }
        for c in 0..k {
            if counts[c] > 0 {
                l2_normalize(&mut sums[c]);
                centroids[c] = sums[c].clone();
            } else {
                centroids[c] = vectors[(rng.next() as usize) % n].clone();
            }
        }
        if !changed {
            break;
        }
    }
    (labels, centroids)
}

fn silhouette_cosine(vectors: &[Vec<f32>], labels: &[usize], k: usize) -> f32 {
    let n = vectors.len();
    if k <= 1 || n <= k {
        return -1.0;
    }
    let step = (n / 250).max(1);
    let mut sum_s = 0.0f32;
    let mut count_s = 0usize;
    for i in (0..n).step_by(step) {
        let ci = labels[i];
        let mut a_sum = 0.0f32;
        let mut a_cnt = 0usize;
        let mut b_sums = vec![0.0f32; k];
        let mut b_cnts = vec![0usize; k];
        for j in (0..n).step_by(step) {
            if i == j {
                continue;
            }
            let dist = (1.0 - dot(&vectors[i], &vectors[j])).max(0.0);
            let cj = labels[j];
            if cj == ci {
                a_sum += dist;
                a_cnt += 1;
            } else {
                b_sums[cj] += dist;
                b_cnts[cj] += 1;
            }
        }
        if a_cnt == 0 {
            continue;
        }
        let a = a_sum / a_cnt as f32;
        let b = (0..k)
            .filter(|&c| c != ci && b_cnts[c] > 0)
            .map(|c| b_sums[c] / b_cnts[c] as f32)
            .fold(f32::INFINITY, f32::min);
        if b.is_finite() {
            let denom = a.max(b);
            if denom > 1e-6 {
                sum_s += (b - a) / denom;
                count_s += 1;
            }
        }
    }
    if count_s == 0 {
        -1.0
    } else {
        sum_s / count_s as f32
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b.iter()).map(|(x, y)| x * y).sum()
}

pub fn l2_normalize(v: &mut [f32]) {
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 1e-9 {
        for x in v.iter_mut() {
            *x /= norm;
        }
    }
}

struct XorShift64(u64);

impl XorShift64 {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_f64(&mut self) -> f64 {
        (self.next() >> 11) as f64 / ((1u64 << 53) as f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spherical_kmeans_separates_orthogonal_clusters() {
        let mut vecs = vec![
            vec![1.0, 0.05, 0.0],
            vec![0.98, 0.02, 0.0],
            vec![0.95, 0.08, 0.0],
            vec![0.02, 1.0, 0.0],
            vec![0.05, 0.99, 0.0],
            vec![0.01, 0.96, 0.0],
            vec![0.0, 0.02, 1.0],
            vec![0.0, 0.04, 0.98],
            vec![0.01, 0.0, 0.99],
        ];
        for v in &mut vecs {
            l2_normalize(v);
        }
        let (k, labels, _) = choose_and_cluster(&vecs, None);
        assert_eq!(k, 3);
        assert_eq!(labels[0], labels[1]);
        assert_eq!(labels[1], labels[2]);
        assert_eq!(labels[3], labels[4]);
        assert_eq!(labels[4], labels[5]);
        assert_eq!(labels[6], labels[7]);
        assert_ne!(labels[0], labels[3]);
        assert_ne!(labels[3], labels[6]);
    }
}
