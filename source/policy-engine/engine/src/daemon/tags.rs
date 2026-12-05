//! Tags on the approval card (D91). The pipeline suggests a tag per payment; a payee the
//! user linked to a tag gets that tag by default; the card shows both and the user can
//! change any payment's tag (and link the payee) while approving. New tags and links are
//! written only once the card is approved.

use engine_proto::TagEdit;

use crate::input;
use crate::storage::{self, DEFAULT_TAG, Writer};
use crate::types::ResolvedTx;

use super::conn::{Stop, stop};

/// One payment's tag as the card shows it, then as the user left it.
#[derive(Debug, Clone, PartialEq)]
pub struct Pick {
    pub tag: String,
    /// `linked`, `suggested`, `created`, `chosen` or `none`.
    pub source: &'static str,
    /// The pipeline's suggestion when it differs from `tag`.
    pub suggested: Option<String>,
    /// `tag` doesn't exist yet: approving creates it.
    pub is_new: bool,
    /// Make `tag` the payee's default once approved.
    pub link: bool,
}

/// The default per payment: the payee's linked tag, else the suggestion (new or existing),
/// else `uncategorized`.
pub fn defaults(
    history: &Writer,
    txs: &[ResolvedTx],
    suggested: &[Option<String>],
) -> anyhow::Result<Vec<Pick>> {
    txs.iter()
        .enumerate()
        .map(|(i, t)| {
            let s = suggested.get(i).cloned().flatten();
            Ok(match (history.linked_tag(t.payee_address)?, s) {
                (Some(l), s) => Pick {
                    suggested: s.filter(|s| s != &l),
                    tag: l,
                    source: "linked",
                    is_new: false,
                    link: false,
                },
                (None, Some(s)) => Pick {
                    is_new: !history.tag_exists(&s)?,
                    tag: s,
                    source: "suggested",
                    suggested: None,
                    link: false,
                },
                (None, None) => Pick {
                    tag: DEFAULT_TAG.into(),
                    source: "none",
                    suggested: None,
                    is_new: false,
                    link: false,
                },
            })
        })
        .collect()
}

/// Every active tag, for the card's picker.
pub fn existing(db: &std::path::Path) -> anyhow::Result<Vec<String>> {
    Ok(storage::Reader::open(db)?
        .list_tags()?
        .into_iter()
        .filter(|t| t.is_active)
        .map(|t| t.tag_id)
        .collect())
}

/// The user's changes from the approve answer. A tag name follows the name rules.
pub fn edit(picks: &mut [Pick], edits: &[TagEdit], history: &Writer) -> Result<(), Stop> {
    for e in edits {
        let n = picks.len();
        let p = picks.get_mut(e.payment).ok_or_else(|| {
            stop(
                "bad_request",
                format!("tag change for payment {} of {n}", e.payment),
            )
        })?;
        let tag = input::name(&e.tag)
            .map_err(|err| stop("bad_request", format!("tag {:?}: {err:#}", e.tag)))?;
        if tag != p.tag {
            p.is_new = !history.tag_exists(&tag)?;
            p.tag = tag;
            p.source = "chosen";
        }
        p.link |= e.link;
    }
    for p in picks.iter_mut() {
        if p.is_new {
            p.source = "created";
        }
    }
    Ok(())
}

/// After approval: creates the new tags, then sets the links the user asked for.
pub fn commit(history: &mut Writer, picks: &[Pick], txs: &[ResolvedTx]) -> anyhow::Result<()> {
    for (p, t) in picks.iter().zip(txs) {
        if p.is_new {
            history.add_tag(&p.tag)?;
        }
        if p.link {
            history.link_tag(t.payee_address, Some(&p.tag))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_primitives::Address;

    fn edit_of(payment: usize, tag: &str, link: bool) -> TagEdit {
        TagEdit {
            payment,
            tag: tag.into(),
            link,
        }
    }

    #[test]
    fn a_link_beats_the_suggestion_and_only_an_approved_card_writes() {
        let dir = std::env::temp_dir().join(format!("pe-tags-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = Writer::open(&dir.join("history.db")).unwrap();
        let txs: Vec<ResolvedTx> = (1..=3)
            .map(|b| ResolvedTx {
                payee_address: Address::repeat_byte(b),
                ..crate::policy::tests::tx(1, 1, None, None)
            })
            .collect();
        w.add_tag("rent").unwrap();
        w.link_tag(txs[0].payee_address, Some("rent")).unwrap();

        // Linked wins (the differing suggestion is kept to show), then a new suggestion,
        // then the default.
        let mut picks = defaults(&w, &txs, &[Some("food".into()), Some("gifts".into())]).unwrap();
        let shown: Vec<_> = (picks.iter())
            .map(|p| (p.tag.as_str(), p.source, p.suggested.as_deref(), p.is_new))
            .collect();
        assert_eq!(
            shown,
            [
                ("rent", "linked", Some("food"), false),
                ("gifts", "suggested", None, true),
                (DEFAULT_TAG, "none", None, false),
            ]
        );

        // Edits: a bad index or name is refused; a change is `chosen`, a new tag `created`.
        assert_eq!(
            edit(&mut picks.clone(), &[edit_of(3, "rent", false)], &w)
                .unwrap_err()
                .code,
            "bad_request"
        );
        assert_eq!(
            edit(&mut picks.clone(), &[edit_of(0, "Rent!", false)], &w)
                .unwrap_err()
                .code,
            "bad_request"
        );
        edit(
            &mut picks,
            &[edit_of(0, " RENT ", true), edit_of(2, "rent", false)],
            &w,
        )
        .unwrap();
        let shown: Vec<_> = (picks.iter())
            .map(|p| (p.tag.as_str(), p.source, p.link))
            .collect();
        assert_eq!(
            shown,
            [
                ("rent", "linked", true),
                ("gifts", "created", false),
                ("rent", "chosen", false),
            ]
        );
        // Nothing was written before the commit.
        assert!(!w.tag_exists("gifts").unwrap());
        commit(&mut w, &picks, &txs).unwrap();
        assert!(w.tag_exists("gifts").unwrap());
        assert_eq!(w.linked_tag(txs[2].payee_address).unwrap(), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
