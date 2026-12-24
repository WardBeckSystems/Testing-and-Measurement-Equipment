//! The NAB groups of the person's own command table: queries chained in one message, one answer with many values.
//! The table (`CommandList.csv` of the APK.audio instruments) is read from this computer; none of it is kept here.

use serde_json::{json, Value};
use std::path::PathBuf;

/// The table: `TEST_EQUIPMENT_COMMANDS`, or `commands.csv` in the host's settings folder, or an APK.audio checkout.
fn table_file() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var("HOME").unwrap_or_default());
    let places = [
        std::env::var("TEST_EQUIPMENT_COMMANDS").ok().map(PathBuf::from),
        Some(home.join(".config/test-equipment-host/commands.csv")),
        Some(home.join("Documents/GitProjects/APK.audio/PODS/POD.THICK/INSTRUMENTS/_komand/CommandList.csv")),
    ];
    places.into_iter().flatten().find(|place| place.is_file())
}

/// The rows of a CSV (Comma-Separated Values) text: a quoted field may hold commas, line ends and doubled quotes.
fn rows(text: &str) -> Vec<Vec<String>> {
    let (mut found, mut row, mut field, mut quoted) = (Vec::new(), Vec::new(), String::new(), false);
    let mut characters = text.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '"' if quoted && characters.peek() == Some(&'"') => field.push(characters.next().unwrap_or('"')),
            '"' => quoted = !quoted,
            ',' if !quoted => row.push(std::mem::take(&mut field)),
            '\r' if !quoted => {}
            '\n' if !quoted => {
                row.push(std::mem::take(&mut field));
                found.push(std::mem::take(&mut row));
            }
            _ => field.push(character),
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        found.push(row);
    }
    found
}

/// Fills each `<argument>` of `message`: the channel the group's name ends with, else the first value listed.
fn filled(message: &str, name: &str, values: &str) -> Option<String> {
    let listed: Vec<&str> = values.split([';', '|']).map(str::trim).filter(|value| !value.is_empty()).collect();
    let channel = name.rsplit_once("CH").map(|(_, number)| format!("CHAN{number}"));
    let mut written = message.to_owned();
    while let Some(start) = written.find('<') {
        let end = start + written[start..].find('>')?;
        let value = listed.iter().find(|value| Some(**value) == channel.as_deref()).or_else(|| listed.iter().find(|value| value.starts_with("CHAN"))).or_else(|| listed.first())?;
        written.replace_range(start..=end, value);
    }
    Some(written)
}

/// The NAB groups of `model`: name, description, the message, and the names and units of the values it answers.
pub fn of_model(model: &str) -> Vec<Value> {
    let Some(text) = table_file().and_then(|file| std::fs::read_to_string(file).ok()) else { return Vec::new() };
    groups_in(&text, model)
}

fn groups_in(text: &str, model: &str) -> Vec<Value> {
    let table = rows(text);
    let Some(titles) = table.first() else { return Vec::new() };
    let column = |title: &str| titles.iter().position(|found| found == title);
    let (Some(of_model), Some(verb), Some(command), Some(long)) = (column("Model"), column("Verb"), column("Command"), column("SCPI")) else { return Vec::new() };
    let short = column("SCPI (short)");
    let cell = |row: &[String], index: Option<usize>| index.and_then(|index| row.get(index)).cloned().unwrap_or_default();
    table
        .iter()
        .skip(1)
        .filter(|row| cell(row, Some(of_model)) == model && cell(row, Some(verb)) == "NAB")
        .filter_map(|row| {
            let name = cell(row, Some(command));
            let message = Some(cell(row, short)).filter(|message| !message.is_empty()).unwrap_or_else(|| cell(row, Some(long)));
            let message = filled(&message, &name, &cell(row, column("Arg values")))?;
            // a group asks at least one question
            if !message.contains('?') || message.split(';').any(|part| crate::instruments::acts(part.split_whitespace().next().unwrap_or_default())) {
                return None;
            }
            Some(json!({ "name": name, "description": cell(row, column("Description")), "message": message,
                         "fields": cell(row, column("Return fields")), "units": cell(row, column("Return unit")) }))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn reads_a_group_and_fills_its_channel() {
        let table = "Model,Verb,Command,Description,SCPI,SCPI (short),Arg values,Return fields,Return unit\n\
                     54641D,NAB,Stats_CH2,\"Volts, both\",,\":MEAS:SOUR <source>;:MEAS:VPP?\",CHAN1; CHAN2,vpp,V\n\
                     54641D,SET,Scale,Scale,,:CHAN1:SCAL <value>,,,\n\
                     54641D,NAB,Self_Test,Self test,,*TST?,,,\n";
        let groups = super::groups_in(table, "54641D");
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["message"], ":MEAS:SOUR CHAN2;:MEAS:VPP?");
        assert_eq!(groups[0]["description"], "Volts, both");
    }
}
