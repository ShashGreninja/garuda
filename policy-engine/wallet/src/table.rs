//! Tables for the chat: a title, a header row and aligned columns. A table is kept as text
//! (title on the first line, header on the second) so it wraps and scrolls like the rest of
//! the log; `Who::Table` draws the first two lines bold.

/// The text of a table, or None when it has no rows (the caller says so in words).
pub fn table(title: &str, header: &[&str], rows: Vec<Vec<String>>) -> Option<String> {
    if rows.is_empty() {
        return None;
    }
    let n = header.len();
    let widths: Vec<usize> = (0..n)
        .map(|i| {
            rows.iter()
                .map(|r| r.get(i).map_or(0, |c| c.chars().count()))
                .chain([header[i].chars().count()])
                .max()
                .unwrap_or(0)
        })
        .collect();
    let line = |cells: Vec<&str>| {
        let mut out: Vec<String> = cells
            .iter()
            .enumerate()
            .map(|(i, c)| format!("{c:<w$}", w = widths[i]))
            .collect();
        // No padding after the last column.
        if let Some(last) = out.last_mut() {
            *last = last.trim_end().to_string();
        }
        out.join("  ")
    };
    let mut text = vec![title.to_string(), line(header.to_vec())];
    for r in &rows {
        text.push(line(
            (0..n)
                .map(|i| r.get(i).map_or("", String::as_str))
                .collect(),
        ));
    }
    Some(text.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_line_up() {
        let t = table(
            "Contacts",
            &["Name", "Address"],
            vec![
                vec!["vinay".into(), "0x7099…79C8".into()],
                vec!["al".into(), "-".into()],
            ],
        )
        .unwrap();
        assert_eq!(t, "Contacts\nName   Address\nvinay  0x7099…79C8\nal     -");
        assert_eq!(table("Contacts", &["Name"], vec![]), None);
    }
}
