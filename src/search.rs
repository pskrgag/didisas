use crate::binary::Function;

pub struct FunctionSearch {
    pub query: String,
    pub matches: Vec<(usize, Vec<usize>)>,
    pub selected: usize,
    pub offset: usize,
}

impl FunctionSearch {
    pub fn new(functions: &[Function], current: usize) -> Self {
        Self {
            query: String::new(),
            matches: (0..functions.len())
                .map(|index| (index, Vec::new()))
                .collect(),
            selected: current,
            offset: 0,
        }
    }

    pub fn update(&mut self, functions: &[Function]) {
        let query: Vec<_> = self.query.chars().collect();
        let mut ranked: Vec<_> = functions
            .iter()
            .enumerate()
            .filter_map(|(index, function)| {
                fuzzy_match(&function.name, &query)
                    .map(|(score, positions)| (score, index, positions))
            })
            .collect();
        ranked.sort_unstable_by_key(|(score, index, _)| (std::cmp::Reverse(*score), *index));
        self.matches = ranked
            .into_iter()
            .map(|(_, index, positions)| (index, positions))
            .collect();
        self.selected = 0;
        self.offset = 0;
    }

    pub fn move_selection(&mut self, backwards: bool) {
        self.selected = if backwards {
            self.selected.saturating_sub(1)
        } else {
            (self.selected + 1).min(self.matches.len().saturating_sub(1))
        };
    }
}

// Ordered subsequences match, with bonuses for runs and symbol boundaries.
// Character indices are retained for highlighting without slicing UTF-8 names.
fn fuzzy_match(name: &str, query: &[char]) -> Option<(i64, Vec<usize>)> {
    if query.is_empty() {
        return Some((0, Vec::new()));
    }
    let mut positions = Vec::with_capacity(query.len());
    let mut score = -(name.chars().count() as i64);
    let mut previous = None;
    for (index, character) in name.chars().enumerate() {
        if character.eq_ignore_ascii_case(&query[positions.len()]) {
            score += 10;
            if index == 0
                || previous.is_some_and(|p: char| {
                    !p.is_alphanumeric() || (p.is_lowercase() && character.is_uppercase())
                })
            {
                score += 20;
            }
            if positions.last().is_some_and(|last| *last + 1 == index) {
                score += 15;
            }
            positions.push(index);
            if positions.len() == query.len() {
                if name.chars().count() == query.len() {
                    score += 10_000;
                }
                return Some((score, positions));
            }
        }
        previous = Some(character);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::fuzzy_match;

    #[test]
    fn matches_case_insensitive_subsequences_and_rejects_wrong_order() {
        let query: Vec<_> = "VAc".chars().collect();
        assert!(fuzzy_match("root.Vm.attach_console", &query).is_some());
        assert!(fuzzy_match("console.attach.Vm", &query).is_none());
    }

    #[test]
    fn ranks_exact_names_and_contiguous_matches_first() {
        let query: Vec<_> = "main".chars().collect();
        let exact = fuzzy_match("main", &query).unwrap().0;
        let contiguous = fuzzy_match("app.main", &query).unwrap().0;
        let scattered = fuzzy_match("module.attach.internal.new", &query).unwrap().0;
        assert!(exact > contiguous && contiguous > scattered);
    }

    #[test]
    fn highlights_character_positions_in_unicode_names() {
        assert_eq!(fuzzy_match("λ::Main", &['m', 'n']).unwrap().1, [3, 6]);
    }
}
