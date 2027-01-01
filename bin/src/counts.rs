use std::{collections::HashMap, process::Command};

use crate::cli::extract_month_from_text;

const COUNTS_URL: &str = "https://database.lichess.org/standard/counts.txt";

pub(crate) fn fetch_game_counts() -> Result<HashMap<String, u64>, String> {
    let output = Command::new("curl")
        .args(["-fsSL", "--retry", "3", COUNTS_URL])
        .output()
        .map_err(|error| format!("failed to spawn curl for Lichess counts: {error}"))?;
    if !output.status.success() {
        return Err(format!(
            "failed to fetch Lichess counts: curl exited with {}",
            output.status
        ));
    }
    let text = String::from_utf8(output.stdout)
        .map_err(|error| format!("Lichess counts response is not UTF-8: {error}"))?;
    let mut counts = HashMap::new();
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(filename) = fields.next() else {
            continue;
        };
        let Some(count) = fields.next() else {
            continue;
        };
        let Ok(count) = count.parse::<u64>() else {
            continue;
        };
        if let Some(month) = extract_month_from_text(filename) {
            counts.insert(month, count);
        }
    }
    Ok(counts)
}
