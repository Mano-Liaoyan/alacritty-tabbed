//! Release tags, such as `v0.18.0-dev.tabbed.8`, and which of two is newer.
//!
//! A tag is a semantic version after an optional `v`, ordered as semantic versions are: by the
//! three numbers, then a version without a pre-release part after one with it, then the parts of
//! the pre-release one by one, numbers by value and before words.

use std::cmp::Ordering;

/// The version a release tag names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    core: [u64; 3],
    pre: Vec<Part>,
}

/// A part of the pre-release, between its dots. Numbers come before words.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Word(String),
}

impl Version {
    /// The version of `tag`, if it names one.
    pub fn parse(tag: &str) -> Option<Self> {
        let tag = tag.trim();
        let tag = tag.strip_prefix('v').unwrap_or(tag);
        // Build metadata, after a `+`, does not order versions.
        let tag = tag.split('+').next()?;
        let (core, pre) = match tag.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (tag, None),
        };

        let mut numbers = core.split('.').map(|number| number.parse::<u64>().ok());
        let core = [numbers.next()??, numbers.next()??, numbers.next()??];
        if numbers.next().is_some() {
            return None;
        }

        let part = |part: &str| match part {
            "" => None,
            _ => Some(part.parse().map_or_else(|_| Part::Word(part.into()), Part::Number)),
        };
        let pre = match pre {
            Some(pre) => pre.split('.').map(part).collect::<Option<_>>()?,
            None => Vec::new(),
        };
        Some(Self { core, pre })
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core.cmp(&other.core).then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => self.pre.cmp(&other.pre),
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Whether the release tagged `latest` is newer than the one tagged `current`; never for a tag
/// that names no version.
pub fn newer(latest: &str, current: &str) -> bool {
    match (Version::parse(latest), Version::parse(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_read_with_or_without_v() {
        assert_eq!(Version::parse("v0.18.0-dev.tabbed.8"), Version::parse("0.18.0-dev.tabbed.8"));
        assert!(Version::parse("v1.2.3").is_some());
        assert!(Version::parse("v1.2.3+build.5").is_some());
    }

    #[test]
    fn what_is_not_a_version_is_not_read() {
        for tag in ["", "v", "latest", "v1.2", "v1.2.3.4", "v1.x.3", "v1.2.3-", "v1.2.3-a..b"] {
            assert_eq!(Version::parse(tag), None, "{tag}");
        }
    }

    #[test]
    fn the_fork_s_releases_are_ordered_by_their_number() {
        assert!(newer("v0.18.0-dev.tabbed.9", "v0.18.0-dev.tabbed.8"));
        assert!(newer("v0.18.0-dev.tabbed.10", "v0.18.0-dev.tabbed.9"));
        assert!(!newer("v0.18.0-dev.tabbed.8", "v0.18.0-dev.tabbed.8"));
        assert!(!newer("v0.18.0-dev.tabbed.7", "v0.18.0-dev.tabbed.8"));
    }

    #[test]
    fn a_release_of_upstream_s_version_is_newer_than_its_development() {
        assert!(newer("v0.18.0-tabbed.1", "v0.18.0-dev.tabbed.8"));
        assert!(newer("v0.18.0", "v0.18.0-dev.tabbed.8"));
        assert!(newer("v0.19.0-dev.tabbed.1", "v0.18.0-tabbed.5"));
        assert!(newer("v1.0.0", "v0.99.99"));
        assert!(!newer("v0.17.9", "v0.18.0-dev.tabbed.1"));
    }

    #[test]
    fn pre_releases_compare_as_semantic_versions_do() {
        let order = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
        ];
        for pair in order.windows(2) {
            assert!(newer(pair[1], pair[0]), "{} > {}", pair[1], pair[0]);
            assert!(!newer(pair[0], pair[1]), "{} < {}", pair[0], pair[1]);
        }
    }

    #[test]
    fn an_unreadable_tag_is_never_newer() {
        assert!(!newer("nightly", "v0.18.0"));
        assert!(!newer("v0.19.0", "nightly"));
    }
}
