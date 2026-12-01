//! The open person list without egui: the entries a search keeps, and where the arrow keys move
//! the highlight. An entry is what picking it sets, so the highlight survives a search that keeps
//! its entry and follows the first match of one that drops it.

use review_core::UserIdentity;
use review_store::ListPerson;

use super::{ANYONE, ME, someone};

/// One entry of the list: the person picking it chooses, `None` for anyone.
pub(super) type Entry = Option<ListPerson>;

/// A step of the highlight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Move {
    Up,
    Down,
}

/// The entries `search` keeps, in the list's order: "Anyone", "Me", then `people`. An entry stays
/// when its name or login contains the search, ignoring case and the spaces around it; "Me" also
/// answers to `me`'s own name and login. An empty search keeps every entry.
pub(super) fn entries(
    search: &str,
    me: Option<&UserIdentity>,
    people: Vec<UserIdentity>,
) -> Vec<Entry> {
    let needle = search.trim().to_lowercase();
    let hit = |text: &str| text.to_lowercase().contains(&needle);
    let names = |identity: &UserIdentity| {
        hit(&identity.display_name) || identity.login.as_deref().is_some_and(hit)
    };
    let mut entries = Vec::with_capacity(people.len() + 2);
    if hit(ANYONE) {
        entries.push(None);
    }
    if hit(ME) || me.is_some_and(names) {
        entries.push(Some(ListPerson::Me));
    }
    entries.extend(
        people.into_iter().filter(|person| names(person)).map(|person| Some(someone(person))),
    );
    entries
}

/// Where the keyboard is in `entries`: on `kept` while the list still holds it, else on the
/// first entry; nowhere in an empty list.
pub(super) fn highlight(entries: &[Entry], kept: Option<&Entry>) -> Option<usize> {
    kept.and_then(|kept| entries.iter().position(|entry| entry == kept))
        .or_else(|| (!entries.is_empty()).then_some(0))
}

/// The highlight at `at` in a list of `len` entries moved one `step`, held at either end; a
/// list without a highlight starts at its first entry.
pub(super) fn step(at: Option<usize>, len: usize, step: Move) -> Option<usize> {
    let last = len.checked_sub(1)?;
    Some(match (at, step) {
        (None, _) => 0,
        (Some(index), Move::Up) => index.saturating_sub(1),
        (Some(index), Move::Down) => (index + 1).min(last),
    })
}

#[cfg(test)]
mod tests {
    use review_core::UserIdentity;
    use review_store::ListPerson;

    use super::{Entry, Move, entries, highlight, step};

    fn person(id: &str, name: &str, login: &str) -> UserIdentity {
        UserIdentity {
            id: id.to_owned(),
            display_name: name.to_owned(),
            login: Some(login.to_owned()),
            avatar_url: None,
        }
    }

    fn people() -> Vec<UserIdentity> {
        vec![person("2", "Grace Hopper", "ghopper"), person("3", "Linus Torvalds", "torvalds")]
    }

    /// The entries' names: "Anyone", "Me" or the person's.
    fn names(entries: &[Entry]) -> Vec<&str> {
        entries
            .iter()
            .map(|entry| match entry {
                None => "Anyone",
                Some(ListPerson::Me) => "Me",
                Some(ListPerson::Someone { display_name, .. }) => display_name.as_str(),
            })
            .collect()
    }

    #[test]
    fn a_search_keeps_names_and_logins_that_contain_it_ignoring_case() {
        let me = person("1", "Ada Lovelace", "ada");
        let every = entries("", Some(&me), people());
        assert_eq!(names(&every), ["Anyone", "Me", "Grace Hopper", "Linus Torvalds"]);
        assert_eq!(names(&entries("  HOP ", Some(&me), people())), ["Grace Hopper"]);
        assert_eq!(names(&entries("torv", Some(&me), people())), ["Linus Torvalds"], "by login");
        assert_eq!(names(&entries("lovel", Some(&me), people())), ["Me"], "me by my own name");
        assert_eq!(names(&entries("e", None, people())), ["Anyone", "Me", "Grace Hopper"]);
        assert_eq!(names(&entries("nobody", Some(&me), people())), [] as [&str; 0]);
    }

    #[test]
    fn the_highlight_stays_on_its_entry_and_falls_back_to_the_first() {
        let all = entries("", None, people());
        let linus = all[3].clone();
        assert_eq!(highlight(&all, Some(&linus)), Some(3), "kept while listed");
        let grace_only = entries("grace", None, people());
        assert_eq!(
            highlight(&grace_only, Some(&linus)),
            Some(0),
            "the first match once it is gone"
        );
        assert_eq!(highlight(&all, None), Some(0));
        assert_eq!(highlight(&[], Some(&linus)), None, "nothing to highlight");
    }

    #[test]
    fn the_arrows_move_one_entry_and_stop_at_the_ends() {
        assert_eq!(step(None, 4, Move::Down), Some(0));
        assert_eq!(step(None, 4, Move::Up), Some(0));
        assert_eq!(step(Some(1), 4, Move::Down), Some(2));
        assert_eq!(step(Some(3), 4, Move::Down), Some(3), "held at the last");
        assert_eq!(step(Some(1), 4, Move::Up), Some(0));
        assert_eq!(step(Some(0), 4, Move::Up), Some(0), "held at the first");
        assert_eq!(step(Some(2), 0, Move::Down), None, "an empty list");
    }
}
