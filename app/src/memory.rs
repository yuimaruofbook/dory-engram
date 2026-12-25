//! Engramer fact memory: a port of `EngramAdapter.fit` / `lookup` (orders 2-5, no reference model)
//! and of the answer paths in dory_engram/memory.py.

use std::collections::HashMap;
use unicode_normalization::UnicodeNormalization;

const ORDERS: std::ops::RangeInclusive<usize> = 2..=5;
const L1: f64 = 0.05;
pub const STRENGTH: f32 = 2.0;

pub struct Entry {
    pub prompt: Vec<i32>,
    pub path: Vec<(i32, f32)>,
}

pub fn normalize(text: &str) -> String {
    let folded = text.nfkc().collect::<String>().to_lowercase();
    let joined = folded.split_whitespace().collect::<Vec<_>>().join(" ");
    joined.trim_end_matches(['?', '.', '!', '。', '？', '！']).to_string()
}

pub fn parse_facts(text: &str) -> Result<Vec<(String, String)>, String> {
    let mut facts: Vec<(String, String)> = Vec::new();
    for (i, line) in text.lines().map(str::trim).enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (q, a) = line.split_once("|||").ok_or(format!("facts line {}: expected 'question ||| answer'", i + 1))?;
        let (q, a) = (q.trim(), a.trim());
        if q.is_empty() || a.is_empty() {
            return Err(format!("facts line {}: empty question or answer", i + 1));
        }
        if facts.iter().any(|(k, _)| normalize(k) == normalize(q)) {
            return Err(format!("facts line {}: duplicate question", i + 1));
        }
        facts.push((q.into(), a.into()));
    }
    Ok(facts)
}

/// L1-penalized softmax weights for one context (see engramer/_fit.py for the derivation).
fn fit_row(counts: &[(i32, u32)], vocab: usize) -> Vec<(i32, f32)> {
    let total: u32 = counts.iter().map(|c| c.1).sum();
    let freq: Vec<f64> = counts.iter().map(|c| c.1 as f64 / total as f64).collect();
    let unseen = (vocab - counts.len()) as f64;
    let (mut lo, mut hi) = (L1 / vocab as f64, 1.0f64);
    for _ in 0..60 {
        let mid = lo.sqrt() * hi.sqrt();
        let mass = unseen * mid + freq.iter().map(|f| mid.clamp(f - L1, f + L1)).sum::<f64>();
        if mass < 1.0 { lo = mid } else { hi = mid }
    }
    counts
        .iter()
        .zip(&freq)
        .map(|(c, f)| (c.0, (hi.clamp(f - L1, f + L1).ln() - hi.ln()) as f32))
        .filter(|(_, w)| w.abs() > 1e-9)
        .collect()
}

pub struct Memory(HashMap<String, Entry>);

impl Memory {
    pub fn build(
        facts: &[(String, String)],
        vocab: usize,
        eos: i32,
        mut tokenize: impl FnMut(&str) -> Result<Vec<i32>, String>,
        prompt: impl Fn(&str) -> String,
    ) -> Result<Memory, String> {
        let mut table: HashMap<Vec<i32>, Vec<(i32, u32)>> = HashMap::new();
        let mut docs = Vec::new();
        for (question, answer) in facts {
            let mut doc = tokenize(&prompt(question))?;
            let start = doc.len();
            doc.extend(tokenize(answer)?);
            doc.push(eos);
            for order in ORDERS {
                for end in order..doc.len() {
                    let row = table.entry(doc[end - order..end].to_vec()).or_default();
                    match row.iter_mut().find(|c| c.0 == doc[end]) {
                        Some(c) => c.1 += 1,
                        None => row.push((doc[end], 1)),
                    }
                }
            }
            docs.push((question, doc, start));
        }
        let lookup = |ids: &[i32]| {
            ORDERS.rev().filter(|o| *o <= ids.len()).find_map(|order| {
                let row = fit_row(table.get(&ids[ids.len() - order..])?, vocab);
                (!row.is_empty()).then_some(row)
            })
        };
        let mut entries = HashMap::new();
        for (question, doc, start) in docs {
            let path: Vec<(i32, f32)> = (start..doc.len())
                .map_while(|i| lookup(&doc[..i])?.into_iter().find(|w| w.0 == doc[i] && w.1 > 0.0))
                .collect();
            if path.is_empty() {
                return Err(format!("memory could not learn the answer to: {question}"));
            }
            entries.insert(normalize(question), Entry { prompt: doc[..start].to_vec(), path });
        }
        Ok(Memory(entries))
    }

    pub fn route(&self, question: &str) -> Option<&Entry> {
        self.0.get(&normalize(question))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts_and_routing() {
        assert_eq!(normalize("  ＷＨＡＴ  is it？ "), "what is it");
        assert!(parse_facts("Q? ||| a\nq ||| b").is_err());
        assert!(parse_facts("no separator").is_err());
        let facts = parse_facts("# c\n\nWhat is X? ||| X is one\nWhat is Y? ||| Y is two").unwrap();
        let mut ids: Vec<String> = Vec::new();
        let memory = Memory::build(
            &facts, 131072, 99,
            |t| Ok(t.split(' ').map(|w| ids.iter().position(|i| i == w).unwrap_or_else(|| { ids.push(w.into()); ids.len() - 1 }) as i32).collect()),
            |q| format!("ask {q} now"),
        ).unwrap();
        let entry = memory.route("what is x").unwrap();
        assert_eq!(entry.path.len(), 4); // three words and the end token
        // ln(0.95) - ln(0.05 / 131071): the value engramer 0.3 gives for a context with one continuation
        assert!((entry.path[1].1 - 14.7279).abs() < 1e-3, "{}", entry.path[1].1);
        assert!(memory.route("What is Z?").is_none());
    }

    #[test]
    fn mixed_contexts_match_engramer() {
        let row = fit_row(&[(1, 2), (2, 1)], 100);
        assert_eq!(row.len(), 2);
        assert!((row[0].1 - 6.4041).abs() < 1e-3 && (row[1].1 - 5.6264).abs() < 1e-3, "{row:?}");
    }
}
