//! Local OCR text cleaning and universal question/option extraction (`Kalki`).
//!
//! Supports:
//! - Standard: `A) ...`, `A. ...`, `A: ...`, `A- ...`, `(A) ...`, `[A] ...`
//! - Bulleted: `- A. ...`, `* A) ...`, `• A: ...`, `— A. ...`
//! - Numbered: `1) ...`, `1. ...`, `(1) ...`, `- 1. ...` (mapped 1->A, 2->B, 3->C, 4->D)
//! - Inline / 2-column: `A. 8   B. 4` / `C. 2   D. 1`
//! - Lowercase option labels (`a)`, `b.`, etc.)
//!
//! Runs 100% locally on Windows before sending extracted text to the
//! MAHARSHI cloud backend. Never invents missing content.

use std::collections::HashMap;

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExtractedQuestionPayload {
    pub question_text: String,
    pub options: HashMap<String, String>,
    pub ocr_confidence: f64,
    pub likely_has_diagram: bool,
}

pub fn clean_ocr_text(raw: &str) -> String {
    raw.replace("\r\n", "\n")
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn normalize_label(raw_label: &str) -> Option<String> {
    match raw_label.trim().to_ascii_uppercase().as_str() {
        "A" | "1" => Some("A".to_string()),
        "B" | "2" => Some("B".to_string()),
        "C" | "3" => Some("C".to_string()),
        "D" | "4" => Some("D".to_string()),
        _ => None,
    }
}

/// Splits a single line containing 2+ inline options like `A. 8  B. 4` or `C. 2  D. 1`.
fn extract_inline_options(line: &str) -> Vec<(String, String)> {
    let marker_re =
        Regex::new(r"(?:^|\s)(?:[-•*—]\s*)?[\(\[]?([A-Da-d1-4])[\)\].:\-]\s+")
            .expect("valid inline marker regex");

    let matches: Vec<_> = marker_re.captures_iter(line).collect();
    if matches.len() < 2 {
        return Vec::new();
    }

    let mut found = Vec::new();
    for (idx, caps) in matches.iter().enumerate() {
        let whole = caps.get(0).unwrap();
        let val_start = whole.end();
        let val_end = if idx + 1 < matches.len() {
            matches[idx + 1].get(0).unwrap().start()
        } else {
            line.len()
        };
        if let Some(lbl) = normalize_label(&caps[1]) {
            let txt = line[val_start..val_end].trim().to_string();
            if !txt.is_empty() {
                found.push((lbl, txt));
            }
        }
    }
    if found.len() >= 2 {
        found
    } else {
        Vec::new()
    }
}

/// Parses OCR-extracted text into question_text + A/B/C/D options + confidence estimate.
pub fn parse_ocr_question(raw_text: &str, engine_confidence: f64) -> ExtractedQuestionPayload {
    let cleaned = clean_ocr_text(raw_text);
    let choice_re =
        Regex::new(r"^\s*(?:[-•*—]\s*)?[\(\[]?([A-Da-d1-4])[\)\].:\-]\s+(.+)$")
            .expect("valid choice regex");

    let mut options: HashMap<String, String> = HashMap::new();
    let mut question_lines: Vec<String> = Vec::new();

    for line in cleaned.lines() {
        let has_all_four = options.contains_key("A")
            && options.contains_key("B")
            && options.contains_key("C")
            && options.contains_key("D");

        if options.contains_key("A") && options.contains_key("B") && line.trim_end().ends_with('?') {
            options.clear();
            question_lines.clear();
            question_lines.push(line.to_string());
            continue;
        }

        // Once a full A/B/C/D set is captured for the current question, ignore
        // stray option-like lines lower on the screen unless a new '?' question starts.
        if has_all_four {
            continue;
        }

        let inline = extract_inline_options(line);
        if !inline.is_empty() {
            for (lbl, txt) in inline {
                if lbl == "A" && options.contains_key("A") {
                    options.clear();
                }
                options.insert(lbl, txt);
            }
            continue;
        }

        if let Some(caps) = choice_re.captures(line) {
            if let Some(label) = normalize_label(&caps[1]) {
                let text = caps[2].trim().to_string();
                if label == "A" && options.contains_key("A") {
                    options.clear();
                }
                options.insert(label, text);
                continue;
            }
        }

        if !options.is_empty() && line.trim_end().ends_with('?') {
            options.clear();
            question_lines.clear();
        }
        question_lines.push(line.to_string());
    }

    // Always send the full cleaned OCR text to the cloud so the LLM can
    // accurately identify the question and all options even if OCR formatting is noisy.
    let question_text = cleaned.clone();

    let lower = cleaned.to_ascii_lowercase();
    let likely_has_diagram = lower.contains("figure")
        || lower.contains("diagram")
        || lower.contains("graph shown")
        || lower.contains("chart below")
        || lower.contains("image");

    let adjusted_confidence = if cleaned.len() < 8 {
        engine_confidence.min(0.25)
    } else {
        engine_confidence.clamp(0.0, 1.0)
    };

    ExtractedQuestionPayload {
        question_text,
        options,
        ocr_confidence: adjusted_confidence,
        likely_has_diagram,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_mcq_options_and_question() {
        let raw = "What is the output of 2 + 2?\nA) 3\nB) 4\nC) 5\nD) 6";
        let parsed = parse_ocr_question(raw, 0.95);
        assert!(parsed.question_text.contains("What is the output of 2 + 2?"));
        assert_eq!(parsed.options.get("A").map(String::as_str), Some("3"));
        assert_eq!(parsed.options.get("B").map(String::as_str), Some("4"));
        assert_eq!(parsed.options.get("C").map(String::as_str), Some("5"));
        assert_eq!(parsed.options.get("D").map(String::as_str), Some("6"));
        assert!((parsed.ocr_confidence - 0.95).abs() < 1e-6);
    }

    #[test]
    fn preserves_code_and_math() {
        let raw = "Solve for x: 2x + 3 = 11\ndef f(x): return 2*x + 3";
        let parsed = parse_ocr_question(raw, 0.92);
        assert!(parsed.question_text.contains("2x + 3 = 11"));
        assert!(parsed.question_text.contains("def f(x): return 2*x + 3"));
    }

    #[test]
    fn short_ocr_output_marks_low_confidence() {
        let parsed = parse_ocr_question("?", 0.9);
        assert!(parsed.ocr_confidence <= 0.25);
    }

    #[test]
    fn avoids_mixing_options_from_earlier_question() {
        let raw = "Old question?\nA) 1 bit\nB) 4 bits\nC) 3 bits\nD) 2 bits\nNew question?\nA) 0.105\nB) 0.200\nC) 0.500\nD) 0.900";
        let parsed = parse_ocr_question(raw, 0.95);
        assert!(parsed.question_text.contains("New question?"));
        assert_eq!(parsed.options.get("A").map(String::as_str), Some("0.105"));
        assert_eq!(parsed.options.get("D").map(String::as_str), Some("0.900"));
    }

    #[test]
    fn extracts_bulleted_and_numbered_and_inline_options() {
        let raw1 = "Question: What is its z-score?\n- A. 8\n- B. 4\n- C. 1\n- D. 2";
        let p1 = parse_ocr_question(raw1, 0.95);
        assert_eq!(p1.options.get("D").map(String::as_str), Some("2"));

        let raw2 = "Pick one:\n1) Alpha\n2) Beta\n3) Gamma\n4) Delta";
        let p2 = parse_ocr_question(raw2, 0.95);
        assert_eq!(p2.options.get("A").map(String::as_str), Some("Alpha"));
        assert_eq!(p2.options.get("C").map(String::as_str), Some("Gamma"));

        let raw3 = "Which is prime?\nA) 4  B) 6  C) 7  D) 9";
        let p3 = parse_ocr_question(raw3, 0.95);
        assert_eq!(p3.options.get("C").map(String::as_str), Some("7"));
    }

    #[test]
    fn stops_after_complete_abcd_so_lower_text_cannot_overwrite() {
        let raw = "What is its z-score?\nA. 8\t\t\tB. 4\nC. 2\t\t\tD. 1\nSome chat log below:\n- C. 99\n- D. 100";
        let parsed = parse_ocr_question(raw, 0.95);
        assert_eq!(parsed.options.get("A").map(String::as_str), Some("8"));
        assert_eq!(parsed.options.get("B").map(String::as_str), Some("4"));
        assert_eq!(parsed.options.get("C").map(String::as_str), Some("2"));
        assert_eq!(parsed.options.get("D").map(String::as_str), Some("1"));
    }
}
