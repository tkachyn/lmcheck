//! How large a model is, by its name and by its file.

use crate::text::without_folders;

/// The number of parameters that the name of a model promises, such as 3 billion for `qwen2.5-3b-instruct`. A small model
/// that learned from a large one can have both in its name.
pub(crate) fn size_in_name(name: &str) -> Option<u64> {
    let name = without_folders(name).to_lowercase();
    let words = name.split(|letter: char| !letter.is_ascii_alphanumeric() && letter != '.');
    words.filter_map(size).min()
}

fn size(word: &str) -> Option<u64> {
    let (number, unit) = match (word.strip_suffix('b'), word.strip_suffix('m')) {
        (Some(number), _) => (number, 1e9),
        (_, Some(number)) => (number, 1e6),
        _ => return None,
    };
    // Some models are several of the same size.
    let (count, number) = number.split_once('x').unwrap_or(("1", number));
    let (count, number) = (count.parse::<u32>().ok()?, number.parse::<f64>().ok()?);
    let size = f64::from(count) * number * unit;
    // There are no fractions of a parameter, and no name of a real model promises more than this.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    (1e6..1e14).contains(&size).then_some(size as u64)
}

/// A number of parameters in billions, with one digit after the point.
pub(crate) fn billions(count: u64) -> String {
    let tenths = (count + 50_000_000) / 100_000_000;
    format!("{}.{}", tenths / 10, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::{billions, size_in_name};

    #[test]
    fn reads_the_size_from_a_name() {
        for (name, millions) in [
            ("qwen2.5-3b-instruct", Some(3_000)),
            ("Qwen/Qwen3-30B-A3B:Q4_K_M", Some(30_000)),
            ("deepseek-r1:1.5b", Some(1_500)),
            ("mixtral-8x7b", Some(56_000)),
            ("smollm2-135m", Some(135)),
            ("phi-3-mini-128k-4bit", None),
            ("gemma-3n-e4b", None),
            ("local", None),
            ("/home/anna/llama-70b/SmolLM2-360M-Instruct.gguf", Some(360)),
            ("deepseek-r1-671b-distill-qwen-1.5b", Some(1_500)),
            ("infb", None),
        ] {
            assert_eq!(size_in_name(name), millions.map(|millions: u64| millions * 1_000_000), "{name}");
        }
        assert_eq!(billions(494_000_000), "0.5");
    }
}
