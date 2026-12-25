//! What an open page shows that can change. Whatever writes it says so (`Db::topics`), and each page, and each part of
//! one, follows what it shows.

/// Something that has changed.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Topic {
    /// Which albums this library has.
    Albums(String),
    /// Which photos this library has, or their order.
    Library(String),
    /// How many photos this library has, and what they take.
    Usage(String),
    /// Which albums this library has, or what any of them says in the list of them.
    Cards(String),
    /// An album's title, settings, cover or shares.
    Album(String),
    /// How many photos an album holds, what they take, or its hearts.
    Holds(String),
    /// Which photos are in an album, in what order, or which of them is its cover.
    Photos(String),
    /// A photo: its caption, its files, its shares, or what came of making it.
    Photo(String),
    /// How far along the making of a photo is.
    Progress(String),
    /// Which cameras send photos to this library, or what one last did.
    Cameras(String),
    /// How far cameras that are being set up have got.
    CameraSteps,
}

impl Topic {
    /// Whether it is of something that the list of a library's albums says.
    pub fn is_on_a_card(&self) -> bool {
        matches!(self, Self::Albums(_) | Self::Album(_) | Self::Holds(_))
    }
}

pub type Topics = askamastar::Topics<Topic>;
