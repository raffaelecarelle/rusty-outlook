//! The People tab: which contacts a search shows.

use graph::Contact;

/// Rows drawn at most; a longer match asks for a narrower search.
// ponytail: the list is not virtual; 200 rows draw at once, the rest is counted.
pub const SHOWN: usize = 200;

/// The contacts whose name, company, job title or an address holds every word of `query`,
/// case aside. An empty query matches all.
pub fn matching<'a>(contacts: &'a [Contact], query: &str) -> Vec<&'a Contact> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    contacts
        .iter()
        .filter(|contact| {
            let hay = format!(
                "{} {} {} {}",
                contact.name,
                contact.company,
                contact.job_title,
                contact.emails.join(" ")
            )
            .to_lowercase();
            words.iter().all(|word| hay.contains(word))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contact(name: &str, company: &str, email: &str) -> Contact {
        Contact {
            id: name.into(),
            name: name.into(),
            company: company.into(),
            emails: vec![email.into()],
            ..Contact::default()
        }
    }

    #[test]
    fn a_search_needs_every_word_in_the_name_company_or_an_address() {
        let list = [
            contact("Ann Example", "Example Ltd", "ann@example.test"),
            contact("Bob Sample", "Sample Co", "bob@sample.test"),
        ];
        let names = |query: &str| -> Vec<&str> {
            matching(&list, query)
                .iter()
                .map(|c| c.name.as_str())
                .collect()
        };
        assert_eq!(names("").len(), 2);
        assert_eq!(names("  "), ["Ann Example", "Bob Sample"]);
        assert_eq!(names("ANN"), ["Ann Example"]);
        assert_eq!(names("sample co"), ["Bob Sample"]);
        assert_eq!(names("example.test"), ["Ann Example"]);
        assert!(names("ann bob").is_empty(), "every word must match");
    }
}
