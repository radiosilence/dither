//! What an open page shows that can change. Whatever writes it says so (`Db::topics`), and each page, and each part of
//! one, follows what it shows.

/// Something that has changed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Topic {
    /// Which albums this person has.
    Albums(String),
    /// How many images this person has, and what they take.
    Usage(String),
    /// Which albums this person has, or what any of them says in the list of them.
    Cards(String),
    /// An album's title, settings or cover.
    Album(String),
    /// How many images an album holds, what they take, or its hearts.
    Holds(String),
    /// Which images are in an album, in what order, or which of them is its cover.
    Images(String),
    /// An image: its caption, or what came of making it.
    Image(String),
    /// How far along the making of an image is.
    Progress(String),
}

impl Topic {
    /// Whether it is of something that the list of a person's albums says.
    pub fn is_on_a_card(&self) -> bool {
        matches!(self, Self::Albums(_) | Self::Album(_) | Self::Holds(_))
    }
}

pub type Topics = askamastar::Topics<Topic>;
