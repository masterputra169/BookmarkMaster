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
        if crate::secrets::openrouter_key().is_none() {
            // Offline local-hash embeddings: compute all in one blocking pass + single DB transaction.
            let pairs: Vec<(usize, i64, String)> = missing_idx
                .iter()
                .map(|&i| (i, inputs[i].item_id, inputs[i].text.clone()))
                .collect();
            let computed = tokio::task::spawn_blocking(move || {
                let dims = EMBED_DIMS.max(8) as usize;
                pairs
                    .into_iter()
                    .map(|(idx, id, txt)| (idx, id, crate::ai::local_embedding(&txt, dims)))
                    .collect::<Vec<_>>()
            })
            .await?;
            let mut db_batch = Vec::with_capacity(computed.len());
            for (idx, item_id, mut v) in computed {
                l2_normalize(&mut v);
                db_batch.push((item_id, v.clone()));
                inputs[idx].embedding = Some(v);
            }
            db.set_embeddings_batch(&db_batch)?;
            metrics.set_cluster(ClusterProgress {
                running: true,
                phase: format!("Membuat embedding ({total}/{total})..."),
                done: total,
                total,
                last_error: None,
            });
        } else {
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

                let mut db_batch = Vec::with_capacity(chunk.len());
                for (&idx, mut v) in chunk.iter().zip(vecs.into_iter()) {
                    l2_normalize(&mut v);
                    db_batch.push((inputs[idx].item_id, v.clone()));
                    inputs[idx].embedding = Some(v);
                }
                db.set_embeddings_batch(&db_batch)?;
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
    }

    // Normalize vector dimension (in case user switched embedding models with different dim)
    let dim = inputs
        .iter()
        .filter_map(|x| x.embedding.as_ref().map(|v| v.len()))
        .max()
        .unwrap_or(EMBED_DIMS as usize);

    let mut vectors: Vec<Vec<f32>> = inputs
        .iter()
        .map(|x| {
            let mut v = x.embedding.clone().unwrap_or_else(|| vec![0.0; dim]);
            v.resize(dim, 0.0);
            l2_normalize(&mut v);
            v
        })
        .collect();
    mean_center_vectors(&mut vectors);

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
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::with_capacity(k);
    for (name, _) in &mut out {
        let base = name.clone();
        let mut candidate = base.clone();
        let mut n = 2usize;
        while !seen.insert(candidate.to_ascii_lowercase()) {
            candidate = normalize_category(&format!("{base} {n}"));
            n += 1;
        }
        *name = candidate;
    }
    out
}

/// Removes the shared anisotropic cone bias from unit embeddings and re-normalizes.
pub fn mean_center_vectors(vectors: &mut [Vec<f32>]) {
    let n = vectors.len();
    let d = vectors.first().map(|v| v.len()).unwrap_or(0);
    if n < 4 || d == 0 {
        return;
    }
    let mut mean = vec![0.0f32; d];
    for v in vectors.iter() {
        for (m, &x) in mean.iter_mut().zip(v.iter()) {
            *m += x;
        }
    }
    let inv = 1.0 / n as f32;
    for m in &mut mean {
        *m *= inv;
    }
    for v in vectors.iter_mut() {
        let mut norm_sq = 0.0f32;
        for (x, &m) in v.iter_mut().zip(mean.iter()) {
            let shifted = *x - m;
            norm_sq += shifted * shifted;
            *x = shifted;
        }
        let norm = norm_sq.sqrt();
        if norm > 1e-6 {
            let inv_n = 1.0 / norm;
            for x in v.iter_mut() {
                *x *= inv_n;
            }
        }
    }
}

fn mean_center_flat(flat: &mut [f32], n: usize, d: usize) {
    if n < 4 || d == 0 {
        return;
    }
    let mut mean = vec![0.0f32; d];
    for i in 0..n {
        let src = &flat[i * d..(i + 1) * d];
        for (m, &x) in mean.iter_mut().zip(src.iter()) {
            *m += x;
        }
    }
    let inv = 1.0 / n as f32;
    for m in &mut mean {
        *m *= inv;
    }
    for i in 0..n {
        let v = &mut flat[i * d..(i + 1) * d];
        let mut norm_sq = 0.0f32;
        for (x, &m) in v.iter_mut().zip(mean.iter()) {
            let shifted = *x - m;
            norm_sq += shifted * shifted;
        }
        if norm_sq > 1e-12 {
            let inv_n = 1.0 / norm_sq.sqrt();
            for (x, &m) in v.iter_mut().zip(mean.iter()) {
                *x = (*x - m) * inv_n;
            }
        }
    }
}

fn spherical_kmeans_best(
    flat: &[f32],
    n: usize,
    d: usize,
    k: usize,
    base_seed: u64,
    restarts: usize,
) -> (Vec<usize>, Vec<f32>) {
    let mut best_obj = f32::NEG_INFINITY;
    let mut best: Option<(Vec<usize>, Vec<f32>)> = None;
    for r in 0..restarts.max(1) {
        let seed = base_seed.wrapping_add((r as u64) * 1009);
        let (labels, centroids) = spherical_kmeans_flat(flat, n, d, k, seed);
        let obj: f32 = labels
            .iter()
            .enumerate()
            .map(|(i, &cid)| dot(&flat[i * d..(i + 1) * d], &centroids[cid * d..(cid + 1) * d]))
            .sum();
        if obj > best_obj || best.is_none() {
            best_obj = obj;
            best = Some((labels, centroids));
        }
    }
    best.unwrap_or_default()
}

fn flatten_vectors(vectors: &[Vec<f32>]) -> (Vec<f32>, usize, usize) {
    let n = vectors.len();
    let d = vectors.first().map(|v| v.len()).unwrap_or(0);
    let mut flat = Vec::with_capacity(n * d);
    for v in vectors {
        if v.len() >= d {
            flat.extend_from_slice(&v[..d]);
        } else {
            flat.extend_from_slice(v);
            flat.resize(flat.len() + (d - v.len()), 0.0);
        }
    }
    (flat, n, d)
}

fn unflatten_centroids(flat: &[f32], k: usize, d: usize) -> Vec<Vec<f32>> {
    if d == 0 {
        return Vec::new();
    }
    (0..k)
        .map(|ci| flat[ci * d..(ci + 1) * d].to_vec())
        .collect()
}

pub fn choose_and_cluster(vectors: &[Vec<f32>], forced_k: Option<usize>) -> (usize, Vec<usize>, Vec<Vec<f32>>) {
    let (mut flat, n, d) = flatten_vectors(vectors);
    if n == 0 || d == 0 {
        return (0, Vec::new(), Vec::new());
    }
    mean_center_flat(&mut flat, n, d);
    if let Some(fk) = forced_k {
        let min_k = 2usize.min(n);
        let max_k = n.min(24).max(min_k);
        let k = fk.clamp(min_k, max_k);
        let (labels, flat_c) = spherical_kmeans_best(&flat, n, d, k, 42, 3);
        return (k, labels, unflatten_centroids(&flat_c, k, d));
    }

    let (raw_min_k, raw_max_k) = match n {
        0..=19 => (2, 6),
        20..=79 => (3, 10),
        80..=249 => (5, 14),
        250..=799 => (6, 16),
        _ => (8, 18),
    };
    let min_k = raw_min_k.min(n).max(1);
    let max_k = raw_max_k.min(n).max(min_k);
    let mut best_score = f32::NEG_INFINITY;
    let mut best: Option<(usize, Vec<usize>, Vec<f32>)> = None;

    for k in min_k..=max_k {
        let (labels, flat_c) = spherical_kmeans_best(&flat, n, d, k, 42 + k as u64, 3);
        let sil = silhouette_cosine_flat(&flat, n, d, &labels, k);
        let mut score = sil + 0.008 * (k as f32).ln();
        if k >= 4 && n > 0 {
            let mut counts = vec![0usize; k];
            for &cid in &labels {
                counts[cid] += 1;
            }
            let max_share = *counts.iter().max().unwrap_or(&0) as f32 / n as f32;
            if max_share > 0.65 {
                score -= 0.08;
            }
        }
        if score > best_score || best.is_none() {
            best_score = score;
            best = Some((k, labels, flat_c));
        }
    }
    let (k, labels, flat_c) = best.unwrap_or_else(|| {
        let (l, c) = spherical_kmeans_best(&flat, n, d, min_k, 42, 3);
        (min_k, l, c)
    });
    (k, labels, unflatten_centroids(&flat_c, k, d))
}

pub fn spherical_kmeans(vectors: &[Vec<f32>], k: usize, seed: u64) -> (Vec<usize>, Vec<Vec<f32>>) {
    let (flat, n, d) = flatten_vectors(vectors);
    if n == 0 || d == 0 {
        return (vec![], vec![]);
    }
    let k = k.clamp(1, n.max(1));
    let (labels, flat_c) = spherical_kmeans_flat(&flat, n, d, k, seed);
    (labels, unflatten_centroids(&flat_c, k, d))
}

fn spherical_kmeans_flat(flat: &[f32], n: usize, d: usize, k: usize, seed: u64) -> (Vec<usize>, Vec<f32>) {
    let k = k.clamp(1, n.max(1));
    if n == 0 || d == 0 {
        return (vec![], vec![]);
    }

    let mut rng = XorShift64(seed.max(1));
    let mut centroids = Vec::with_capacity(k * d);
    let first = (rng.next() as usize) % n;
    centroids.extend_from_slice(&flat[first * d..(first + 1) * d]);

    let mut dists = vec![1.0f32; n];
    for c_count in 1..k {
        let mut total = 0.0f64;
        for i in 0..n {
            let v = &flat[i * d..(i + 1) * d];
            let mut max_sim = f32::NEG_INFINITY;
            for ci in 0..c_count {
                let s = dot(v, &centroids[ci * d..(ci + 1) * d]);
                if s > max_sim {
                    max_sim = s;
                }
            }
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
        centroids.extend_from_slice(&flat[chosen * d..(chosen + 1) * d]);
    }

    let mut labels = vec![0usize; n];
    let mut sums = vec![0.0f32; k * d];
    let mut counts = vec![0usize; k];

    for _iter in 0..40 {
        let mut changed = false;
        for i in 0..n {
            let v = &flat[i * d..(i + 1) * d];
            let mut best_c = 0;
            let mut best_sim = f32::NEG_INFINITY;
            for ci in 0..k {
                let s = dot(v, &centroids[ci * d..(ci + 1) * d]);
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
        sums.fill(0.0);
        counts.fill(0);
        for (i, &c) in labels.iter().enumerate() {
            counts[c] += 1;
            let dst = &mut sums[c * d..(c + 1) * d];
            let src = &flat[i * d..(i + 1) * d];
            for (a, b) in dst.iter_mut().zip(src.iter()) {
                *a += *b;
            }
        }
        for c in 0..k {
            let dst = &mut centroids[c * d..(c + 1) * d];
            if counts[c] > 0 {
                let sum_slice = &mut sums[c * d..(c + 1) * d];
                l2_normalize(sum_slice);
                dst.copy_from_slice(sum_slice);
            } else {
                let pick = (rng.next() as usize) % n;
                dst.copy_from_slice(&flat[pick * d..(pick + 1) * d]);
            }
        }
        if !changed {
            break;
        }
    }
    (labels, centroids)
}

fn silhouette_cosine_flat(flat: &[f32], n: usize, d: usize, labels: &[usize], k: usize) -> f32 {
    if k <= 1 || n <= k || d == 0 {
        return -1.0;
    }
    let step = (n / 250).max(1);
    let mut sum_s = 0.0f32;
    let mut count_s = 0usize;
    let mut b_sums = vec![0.0f32; k];
    let mut b_cnts = vec![0usize; k];
    for i in (0..n).step_by(step) {
        let vi = &flat[i * d..(i + 1) * d];
        let ci = labels[i];
        let mut a_sum = 0.0f32;
        let mut a_cnt = 0usize;
        b_sums.fill(0.0);
        b_cnts.fill(0);
        for j in (0..n).step_by(step) {
            if i == j {
                continue;
            }
            let vj = &flat[j * d..(j + 1) * d];
            let dist = (1.0 - dot(vi, vj)).max(0.0);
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
    let mut s0 = 0.0f32;
    let mut s1 = 0.0f32;
    let mut s2 = 0.0f32;
    let mut s3 = 0.0f32;
    let mut ac = a.chunks_exact(4);
    let mut bc = b.chunks_exact(4);
    for (x, y) in ac.by_ref().zip(bc.by_ref()) {
        s0 += x[0] * y[0];
        s1 += x[1] * y[1];
        s2 += x[2] * y[2];
        s3 += x[3] * y[3];
    }
    let rem: f32 = ac.remainder().iter().zip(bc.remainder()).map(|(x, y)| x * y).sum();
    s0 + s1 + s2 + s3 + rem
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

    #[test]
    fn choose_and_cluster_single_item_with_forced_k_does_not_panic() {
        let vecs = vec![vec![1.0, 0.0, 0.0]];
        let (k, labels, centroids) = choose_and_cluster(&vecs, Some(3));
        assert_eq!(k, 1);
        assert_eq!(labels, vec![0]);
        assert_eq!(centroids.len(), 1);
    }

    #[test]
    fn auto_clustering_breaks_anisotropic_cone_and_scales_k() {
        // 300 synthetic embeddings across 6 topics, all shifted along a shared cone axis (dim 0..8)
        // so raw pairwise cosine similarity > 0.4, mimicking LLM embedding anisotropy.
        let mut rng = XorShift64(999);
        let dim = 64usize;
        let mut vecs = Vec::with_capacity(300);
        for t in 0..6usize {
            let topic_base = 8 + t * 8;
            for _ in 0..50 {
                let mut v = vec![0.0f32; dim];
                for j in 0..8 {
                    v[j] = 0.7;
                }
                for j in 0..8 {
                    v[topic_base + j] = 0.45 + 0.05 * rng.next_f64() as f32;
                }
                l2_normalize(&mut v);
                vecs.push(v);
            }
        }
        let (k, _labels, _) = choose_and_cluster(&vecs, None);
        assert!(k >= 6, "expected k >= 6, got {k}");
    }
}
