//! Reads the words in a picture with what Windows brings along. Nothing leaves the computer.
use windows::core::*;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapDecoder, BitmapPixelFormat};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::{FileAccessMode, StorageFile};

/// For one of the user's languages, or else for any that is installed. An error if there is none.
fn engine() -> Result<OcrEngine> {
    OcrEngine::TryCreateFromUserProfileLanguages().or_else(|e| {
        let installed = OcrEngine::AvailableRecognizerLanguages()?;
        installed.into_iter().find_map(|l| OcrEngine::TryCreateFromLanguage(&l).ok()).ok_or(e)
    })
}
/// Is there a language Windows can read?
pub fn ready() -> bool {
    engine().is_ok()
}
/// A line of text for each line in the picture; none if there are no words in it. Takes a while.
pub fn read(path: &str) -> Result<Vec<String>> {
    let file = StorageFile::GetFileFromPathAsync(&HSTRING::from(path))?.join()?;
    let stream = file.OpenAsync(FileAccessMode::Read)?.join()?;
    let picture = BitmapDecoder::CreateAsync(&stream)?.join()?.GetSoftwareBitmapConvertedAsync(BitmapPixelFormat::Bgra8, BitmapAlphaMode::Premultiplied)?.join()?;
    let found = engine()?.RecognizeAsync(&picture)?.join()?;
    Ok(found.Lines()?.into_iter().filter_map(|l| l.Text().ok()).map(|t| t.to_string()).collect())
}
