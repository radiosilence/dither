//! XMP: what Lightroom and most other editors write of a photo, in a file beside a raw or inside any other.

use roxmltree::{Document, Node};

use super::{Details, Place, time};

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const XAP: &str = "http://ns.adobe.com/xap/1.0/";
const DC: &str = "http://purl.org/dc/elements/1.1/";
const EXIF: &str = "http://ns.adobe.com/exif/1.0/";

/// The longest read. Hours of masks and brush strokes come to a few megabytes.
pub const MAX: u64 = 16 << 20;

pub fn read(xmp: &[u8]) -> Details {
    let text = String::from_utf8_lossy(xmp);
    // A packet in a TIFF is padded, and one in a file may begin with its byte order.
    let Ok(document) = Document::parse(text.trim_matches(['\0', '\u{feff}', ' ', '\n'])) else {
        return Details::default();
    };
    let one = |namespace, name| property(&document, namespace, name);
    Details {
        // Corrected here, since an editor does not write to a raw. A zone after it may be the computer's, so it is
        // left out.
        taken: one(EXIF, "DateTimeOriginal").and_then(|t| time(&t)),
        place: place(
            one(EXIF, "GPSLatitude"),
            one(EXIF, "GPSLongitude"),
            one(EXIF, "GPSAltitude"),
            one(EXIF, "GPSAltitudeRef").as_deref() == Some("1"),
        ),
        rating: one(XAP, "Rating")
            .and_then(|r| r.parse::<f64>().ok())
            .map(|r| r as i8),
        label: one(XAP, "Label"),
        keywords: list(&document, DC, "subject"),
        title: list(&document, DC, "title").into_iter().next(),
        caption: list(&document, DC, "description").into_iter().next(),
        ..Details::default()
    }
}

/// The nodes that describe the photo itself. Others, deeper, describe what is in it.
fn descriptions<'a, 'i>(document: &'a Document<'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    document
        .descendants()
        .filter(|node| node.has_tag_name((RDF, "RDF")))
        .flat_map(|rdf| rdf.children())
        .filter(|node| node.has_tag_name((RDF, "Description")))
}

/// A property, which XMP writes as an attribute or as an element.
fn property(document: &Document, namespace: &str, name: &str) -> Option<String> {
    descriptions(document).find_map(|node| {
        let element = || {
            node.children()
                .find(|child| child.has_tag_name((namespace, name)))
        };
        let text = node
            .attribute((namespace, name))
            .or_else(|| element()?.text());
        text.map(|text| text.trim().to_owned())
    })
}

/// A property that is a list: keywords, or a text in each of several languages.
fn list(document: &Document, namespace: &str, name: &str) -> Vec<String> {
    descriptions(document)
        .flat_map(|node| node.children())
        .filter(|child| child.has_tag_name((namespace, name)))
        .flat_map(|property| property.descendants())
        .filter(|node| node.has_tag_name((RDF, "li")))
        .filter_map(|item| item.text())
        .map(|text| text.trim().to_owned())
        .filter(|text| !text.is_empty())
        .collect()
}

fn place(
    latitude: Option<String>,
    longitude: Option<String>,
    altitude: Option<String>,
    below: bool,
) -> Option<Place> {
    let altitude = altitude.and_then(|a| {
        let (over, under) = a.split_once('/').unwrap_or((&a, "1"));
        let metres = over.parse::<f64>().ok()? / under.parse::<f64>().ok()?;
        let metres = if below { -metres } else { metres };
        metres.is_finite().then_some(metres)
    });
    Place {
        latitude: degrees(&latitude?, 'S')?,
        longitude: degrees(&longitude?, 'W')?,
        altitude,
    }
    .valid()
}

/// `51,30.4452N` or `51,30,26N`: degrees, minutes, perhaps seconds, and the hemisphere.
fn degrees(text: &str, negative: char) -> Option<f64> {
    let hemisphere = text.chars().last()?;
    let mut degrees = 0.0;
    let mut unit = 1.0;
    for part in text.strip_suffix(hemisphere)?.split(',') {
        degrees += part.trim().parse::<f64>().ok()? / unit;
        unit *= 60.0;
    }
    Some(if hemisphere == negative {
        -degrees
    } else {
        degrees
    })
}
