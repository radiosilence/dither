//! HEIC and AVIF to JPEG with Apple's ImageIO, on iOS, which runs no other
//! programs for `encode::heif_to_jpeg` to call. The picture keeps its
//! metadata, orientation included; the server strips what it must.

use std::path::Path;

use objc2_core_foundation::{CFDictionary, CFNumber, CFString, CFURL, CFURLPathStyle};
use objc2_image_io::{
    CGImageDestination, CGImageSource, kCGImageDestinationLossyCompressionQuality,
};

/// The JPEG quality `encode::heif_to_jpeg`'s other converters write at, 92.
const QUALITY: f64 = 0.92;

fn url(path: &Path) -> Result<objc2_core_foundation::CFRetained<CFURL>, String> {
    let text = path.to_str().ok_or("its path isn't text")?;
    CFURL::with_file_system_path(
        None,
        Some(&CFString::from_str(text)),
        CFURLPathStyle::CFURLPOSIXPathStyle,
        false,
    )
    .ok_or_else(|| "its path isn't a URL".to_string())
}

/// Writes the first picture in `from` to `to` as a JPEG.
pub fn to_jpeg(from: &Path, to: &Path) -> Result<(), String> {
    let (src_url, dst_url) = (url(from)?, url(to)?);
    let jpeg = CFString::from_static_str("public.jpeg");
    let quality = CFNumber::new_f64(QUALITY);
    // SAFETY: each call is given live CoreFoundation objects of the types
    // ImageIO documents, and the options dictionary maps CFString keys to a
    // CFNumber, as `kCGImageDestinationLossyCompressionQuality` expects.
    unsafe {
        let source = CGImageSource::with_url(&src_url, None).ok_or("ImageIO can't read it")?;
        if source.count() == 0 {
            return Err("ImageIO found no picture in it".into());
        }
        let destination = CGImageDestination::with_url(&dst_url, &jpeg, 1, None)
            .ok_or("ImageIO can't write a JPEG there")?;
        let options = CFDictionary::<CFString, CFNumber>::from_slices(
            &[kCGImageDestinationLossyCompressionQuality],
            &[&quality],
        );
        destination.add_image_from_source(&source, 0, Some(options.as_opaque()));
        if !destination.finalize() {
            return Err("ImageIO couldn't finish the JPEG".into());
        }
    }
    if to.is_file() {
        Ok(())
    } else {
        Err("ImageIO wrote nothing".into())
    }
}
