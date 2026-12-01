#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FrontmatterFenceError {
    MissingOpening,
    MissingClosing,
}

/// Borrow the YAML and body slices without changing their line endings or whitespace.
pub(super) fn split_frontmatter(document: &str) -> Result<(&str, &str), FrontmatterFenceError> {
    let document = document.strip_prefix('\u{feff}').unwrap_or(document);
    let mut lines = document.split_inclusive('\n');
    let mut yaml_start = 0;

    for line in lines.by_ref() {
        yaml_start += line.len();
        if is_delimiter(line) {
            let mut yaml_end = yaml_start;
            for line in lines {
                if is_delimiter(line) {
                    return Ok((
                        &document[yaml_start..yaml_end],
                        &document[yaml_end + line.len()..],
                    ));
                }
                yaml_end += line.len();
            }
            return Err(FrontmatterFenceError::MissingClosing);
        }
        if !line.trim().is_empty() {
            break;
        }
    }
    Err(FrontmatterFenceError::MissingOpening)
}

fn is_delimiter(line: &str) -> bool {
    line.trim_end_matches([' ', '\t', '\r', '\n']) == "---"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_delimiters_preserve_exact_body() {
        let document =
            "\u{feff}\r\n \t\r\n--- \t\r\ntext: |\r\n  ---\r\n---\t\r\n\r\n  body  \r\nlast";
        assert_eq!(
            split_frontmatter(document),
            Ok(("text: |\r\n  ---\r\n", "\r\n  body  \r\nlast"))
        );
        assert_eq!(split_frontmatter("---\n---\n\n"), Ok(("", "\n")));
        assert_eq!(split_frontmatter("---\nk: v\n---"), Ok(("k: v\n", "")));
    }

    #[test]
    fn frontmatter_requires_unindented_whole_line_delimiters() {
        assert_eq!(
            split_frontmatter("--- text\nkey: value\n---\n"),
            Err(FrontmatterFenceError::MissingOpening)
        );
        assert_eq!(
            split_frontmatter("---\ntext: |\n  ---\n"),
            Err(FrontmatterFenceError::MissingClosing)
        );
    }
}
