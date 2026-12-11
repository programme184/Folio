use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufRead, BufReader};

#[derive(Deserialize)]
struct Event {
    id: Option<String>,
    seq: Option<i64>,
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Default, Serialize)]
struct ResultRow {
    count: i64,
    seq_sum: i64,
    id_bytes: i64,
    assistant: i64,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("missing journal path")?;
    let file = File::open(path)?;
    let reader = BufReader::with_capacity(256 * 1024, file);
    let mut result = ResultRow::default();
    for line in reader.split(b'\n') {
        let line = line?;
        if let Ok(Event {
            id: Some(id),
            seq: Some(seq),
            kind: Some(kind),
        }) = serde_json::from_slice::<Event>(&line)
        {
            result.count += 1;
            result.seq_sum += seq;
            result.id_bytes += id.len() as i64;
            result.assistant += i64::from(kind == "assistant");
        }
    }
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}
