//! Contacts read from the person's own address books, to suggest
//! recipients and, behind the "sender pictures" switch, to show a
//! sender's photo. Piuma has no address book of its own and never writes
//! to one: the cards are a read-only copy on this device.
//!
//! This is what every kind of address book gives the store: CardDAV
//! (`carddav.rs`, vCards read by `vcard.rs`) and Microsoft Graph
//! (`graph.rs`); JMAP for Contacts will give the same [`Card`]s and
//! [`ContactWrite`]s.

use std::io::Cursor;

/// The most a card may weigh: a larger one is skipped.
pub const MAX_CARD: usize = 1024 * 1024;
/// The most a card's photo may weigh, decoded: a larger one is dropped.
pub const MAX_PHOTO: usize = 256 * 1024;
/// The side of the square thumbnail kept of a photo, in pixels.
pub const THUMBNAIL: u32 = 96;

/// One person (or organization) of an address book.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Card {
    pub uid: Option<String>,
    /// The name to show: the card's formatted name, else its parts, its
    /// nickname, its organization or its first address.
    pub name: String,
    pub org: String,
    pub emails: Vec<CardEmail>,
    /// The photo inside the card, as it came (JPEG, PNG…), at most
    /// [`MAX_PHOTO`]. A photo given as a link is never fetched.
    pub photo: Option<Vec<u8>>,
    /// A group of other cards (vCard `KIND:group`): not a person to
    /// write to, so not kept.
    pub group: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CardEmail {
    /// Lowercase.
    pub email: String,
    /// "work", "home" or the card's own label; empty when it has none.
    pub label: String,
    /// The address the card prefers.
    pub pref: bool,
}

/// A card as an address book holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteCard {
    /// Where it lives in its address book: an absolute URL for CardDAV,
    /// the contact's id for Graph or JMAP.
    pub href: String,
    /// Its version: changes when the card does.
    pub etag: String,
    pub card: Card,
}

/// Where an address book's last sync got to.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BookState {
    /// The server's sync token (WebDAV sync, a Graph delta link, a JMAP
    /// state).
    pub sync_token: Option<String>,
    /// The collection's tag (CalendarServer `getctag`), for servers
    /// without sync tokens.
    pub ctag: Option<String>,
}

/// What a sync asks the store to do, in order: cards to keep (in batches,
/// each written in one transaction), cards gone, then the state reached,
/// kept only once everything before it was written, so a sync cut short
/// starts again from the last state.
#[derive(Debug)]
pub enum ContactWrite<'a> {
    /// How many cards are about to be read, before the first batch: for
    /// "Syncing · 1,200 of 3,480". Nothing to keep.
    Planned(usize),
    Cards(&'a [RemoteCard]),
    Removed(&'a [String]),
    Done(&'a BookState),
}

/// A photo as a small square PNG ([`THUMBNAIL`] pixels a side), cut to
/// fill it; None when it isn't a picture the engine can read.
pub fn thumbnail(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() > MAX_PHOTO {
        return None;
    }
    let image = crate::images::decode(bytes)?;
    let square = image.resize_to_fill(THUMBNAIL, THUMBNAIL, image::imageops::FilterType::Lanczos3);
    let mut out = Vec::new();
    square
        .to_rgba8()
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_photo_becomes_a_small_square() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(300, 200, image::Rgba([200, 120, 40, 255]))
            .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let small = thumbnail(&png).unwrap();
        let back = image::load_from_memory(&small).unwrap();
        assert_eq!((back.width(), back.height()), (THUMBNAIL, THUMBNAIL));
        assert!(thumbnail(b"not a picture").is_none());
        assert!(thumbnail(&vec![0u8; MAX_PHOTO + 1]).is_none());
    }
}
