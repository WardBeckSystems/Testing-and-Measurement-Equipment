//! What an instrument calls itself, and the model that its commands are filed under.
//!
//! The command files are in folders named after a model or a series (`2400`, `E36300 Series`, `HP_8903B`). The
//! instruments of that folder answer otherwise: `MODEL 2400`, `E36312A`, `HP8560A`, `8960 Series 10 E5515C`. Here each
//! such answer is taken to its folder's name.

use crate::groups::plain_name;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The words a maker puts before the model in its answer.
const LEADING_WORDS: [&str; 5] = ["MODEL", "HEWLETT-PACKARD", "AGILENT", "KEYSIGHT", "HP"];

/// The models of a series, and the folder that has their commands: `#` stands for one digit. The exact names come first
/// (`AFG3102` is a model of its own, and no part of the AFG31000 series).
const SERIES: [(&str, &str); 23] = [
    ("33521A", "33521B"),
    ("33522A", "33522B"),
    ("E4411A", "HPE4411A"),
    ("E4411B", "HPE4411A"),
    ("8903B", "HP_8903B"),
    ("859#", "8590 Series"),
    ("E363##A", "E36300 Series"),
    ("E362##A", "E36300 Series"),
    ("EL3####A", "EL30000"),
    ("N3301A", "N3300A"),
    ("AFG31###", "AFG31000"),
    ("AFG3102C", "AFG3102"),
    ("MDO4##4C", "MDO4000C"),
    ("TBS2##4B", "TBS2000B"),
    ("TBS2##2B", "TBS2000B"),
    ("MXO4#", "MXO4"),
    ("MXO4", "MXO4"),
    ("NGL20#", "NGL200"),
    ("NGM20#", "NGM200"),
    ("FSV30##", "FSV3000"),
    ("FSVA30##", "FSV3000"),
    ("DSOZ204A", "Z204"),
    ("PORTABLEONE", "Porta_one"),
];

/// Tells if `name` is of the series `pattern`. An HP 8590 has its version letters after the number, so that one pattern
/// is met by the start of a name.
fn is_of(pattern: &str, name: &str) -> bool {
    let same = |(wanted, held): (char, char)| if wanted == '#' { held.is_ascii_digit() } else { wanted == held };
    let long_enough = if pattern == "859#" { (pattern.len()..=pattern.len() + 2).contains(&name.len()) } else { name.len() == pattern.len() };
    long_enough && pattern.chars().zip(name.chars()).all(same)
}

/// The model in an instrument's answer, with no word of its maker before it: `2400` of `MODEL 2400`, `8560A` of `HP8560A`.
pub fn bare(model: &str) -> String {
    let mut name = model.trim().to_ascii_uppercase();
    // the whole radio test set calls itself by its series first
    if let Some((_, mainframe)) = name.split_once("SERIES 10 ") {
        name = mainframe.to_owned();
    }
    for word in LEADING_WORDS {
        let Some(rest) = name.strip_prefix(word) else { continue };
        let rest = rest.trim_start_matches([' ', '_', '-']);
        // `HP` goes before a number, or before the E of an E4411A
        let numbered = rest.trim_start_matches('E').starts_with(|character: char| character.is_ascii_digit());
        if numbered || (word == "MODEL" && !rest.is_empty()) {
            name = rest.to_owned();
        }
    }
    name
}

/// The model whose commands are those of `model`: its series' folder, or the model itself as its maker writes it.
pub fn library_name(model: &str) -> String {
    let bare = bare(model);
    let plain = plain_name(&bare);
    SERIES.iter().find(|(pattern, _)| is_of(pattern, &plain)).map_or(bare, |(_, folder)| (*folder).to_owned())
}

/// Asks an instrument who it is, in each way that one may know: `*IDN?`, the `ID?` and `IDN?` of those made before the
/// IEEE (Institute of Electrical and Electronics Engineers) 488.2 standard, and the `ID` of an HP 8566B. Gives a maker,
/// model, serial number and firmware with commas between, or the error of the first question.
pub fn identity(mut ask: impl FnMut(&str) -> Result<String, String>) -> Result<String, String> {
    let first = match ask("*IDN?") {
        Ok(answer) => return Ok(answer),
        Err(error) => error,
    };
    for question in ["ID?", "IDN?", "ID"] {
        if let Ok(answer) = ask(question) {
            return Ok(as_identity(&answer));
        }
    }
    Err(first)
}

/// The answer to `ID?` has the model first and its options after it (`HP8563E,001`); an `IDN?` one has the maker first.
fn as_identity(answer: &str) -> String {
    let first = answer.split(',').next().unwrap_or_default();
    if first.chars().any(|character| character.is_ascii_digit()) { format!(",{},,", first.trim()) } else { answer.to_owned() }
}

/// The file of the models a person named, for the instruments that cannot say who they are: one a line, the
/// instrument's identifier, a tab, and its model.
fn file() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config/test-equipment-host/models")
}

fn read(file: &Path) -> BTreeMap<String, String> {
    let held = std::fs::read_to_string(file).unwrap_or_default();
    held.lines().filter_map(|line| line.split_once('\t')).map(|(identifier, model)| (identifier.to_owned(), model.to_owned())).collect()
}

/// The model a person named for the instrument `identifier`.
pub fn by_hand(identifier: &str) -> Option<String> {
    read(&file()).remove(identifier)
}

/// Keeps `model` as the one a person named for the instrument `identifier`; an empty one forgets it.
pub fn keep(identifier: &str, model: &str) -> Result<String, String> {
    keep_in(&file(), identifier, model)
}

fn keep_in(file: &Path, identifier: &str, model: &str) -> Result<String, String> {
    let model = model.trim();
    if !model.is_empty() && crate::groups::family_of(model).is_empty() {
        return Err(format!("no commands are known for {}", model.chars().filter(|character| !character.is_control()).take(40).collect::<String>()));
    }
    let mut models = read(file);
    if model.is_empty() { models.remove(identifier); } else { models.insert(identifier.to_owned(), model.to_owned()); }
    let lines: String = models.iter().map(|(identifier, model)| format!("{identifier}\t{model}\n")).collect();
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    std::fs::write(file, lines).map_err(|error| error.to_string())?;
    Ok(model.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{bare, identity, library_name};

    #[test]
    fn an_answer_is_taken_to_its_folder() {
        for (answer, folder) in [
            ("MODEL 2400", "2400"), ("Model 2602B", "2602B"), ("MODEL DMM6500", "DMM6500"), ("HP8560A", "8560A"), ("HP 8592L", "8590 Series"), ("HP3458A", "3458A"),
            ("Agilent 6032A", "6032A"), ("HP3235", "3235"), ("E36312A", "E36300 Series"), ("EL34143A", "EL30000"), ("AFG31052", "AFG31000"), ("AFG3102", "AFG3102"),
            ("MDO4104C", "MDO4000C"), ("TBS2104B", "TBS2000B"), ("MXO44", "MXO4"), ("NGM202", "NGM200"), ("FSV3013", "FSV3000"), ("E4411A", "HPE4411A"), ("8903B", "HP_8903B"),
            ("8960 Series 10 E5515C", "E5515C"), ("DSOZ204A", "Z204"),
        ] {
            assert_eq!(library_name(answer), folder, "{answer}");
        }
    }

    #[test]
    fn a_model_with_a_table_of_its_own_keeps_its_name() {
        for model in ["54641D", "N9340B", "34401A", "4263A", "33220A", "33210A", "E3631A", "E5071C", "HMP4040", "8560E", "8566B"] {
            assert_eq!((bare(model), library_name(model)), (model.to_owned(), model.to_owned()));
        }
    }

    #[test]
    fn an_old_instrument_is_asked_in_its_own_words() {
        let asked = |known: &'static str, answer: &'static str| identity(move |question| if question == known { Ok(answer.to_owned()) } else { Err(format!("no answer to {question}")) });
        assert_eq!(asked("*IDN?", "Keysight,34465A,1,2").as_deref(), Ok("Keysight,34465A,1,2"));
        assert_eq!(asked("ID?", "HP8563E,001,007").as_deref(), Ok(",HP8563E,,"));
        assert_eq!(asked("IDN?", "HEWLETT PACKARD,8753E,1,7.10").as_deref(), Ok("HEWLETT PACKARD,8753E,1,7.10"));
        assert_eq!(asked("ID", "HP8566B").as_deref(), Ok(",HP8566B,,"));
        assert_eq!(asked("none", ""), Err("no answer to *IDN?".to_owned()));
    }

    #[test]
    fn a_model_named_by_hand_is_kept_and_forgotten() {
        let file = std::env::temp_dir().join(format!("lab-models-{}", std::process::id()));
        assert_eq!(super::keep_in(&file, "one", " 8903B ").as_deref(), Ok("8903B"));
        assert!(super::keep_in(&file, "one", "TOASTER").is_err());
        assert_eq!(super::read(&file).get("one").map(String::as_str), Some("8903B"));
        super::keep_in(&file, "one", "").expect("forgotten");
        assert!(super::read(&file).is_empty());
        let _ = std::fs::remove_file(file);
    }

    /// Over every model folder of the command files: `TEST_EQUIPMENT_COMMANDS`, or those `install.sh` put on this computer.
    #[test]
    fn every_model_of_the_library_has_questions_of_its_own_family() {
        let installed = std::path::Path::new(&std::env::var("HOME").unwrap_or_default()).join(".config/test-equipment-host/visa");
        let folder = std::env::var("TEST_EQUIPMENT_COMMANDS").map_or(installed, std::path::PathBuf::from);
        let mut models = 0;
        for family in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            for folder in std::fs::read_dir(family.path()).into_iter().flatten().flatten() {
                let model = folder.file_name().to_string_lossy().into_owned();
                if !folder.path().join(format!("{model}.api.json")).is_file() {
                    continue;
                }
                models += 1;
                assert_eq!(family.file_name().to_string_lossy().rsplit('.').next(), Some(crate::groups::family_of(&model).as_str()), "{model}");
                assert!(!crate::groups::of_model(&model).is_empty(), "{model} has no question");
            }
        }
        println!("{models} models");
    }
}
