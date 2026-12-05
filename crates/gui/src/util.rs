//! Small helpers shared by the pages: the app context, and decoding images off the UI thread.

use std::path::Path;
use std::rc::Rc;

use adw::prelude::*;
use gtk::gdk;
use gtk::gdk_pixbuf::{Pixbuf, PixbufLoader};
use gtk::glib;

use crate::daemon::Daemon;

/// What every page needs: the daemon, the toast area, and the window (for dialogs).
pub struct Ctx {
    pub daemon: Daemon,
    pub toasts: adw::ToastOverlay,
    pub window: adw::ApplicationWindow,
}

impl Ctx {
    pub fn toast(&self, message: &str) {
        self.toasts.add_toast(adw::Toast::new(message));
    }

    /// Ask the daemon to do something; show the error as a toast if it refuses.
    pub fn call(self: &Rc<Self>, method: &'static str, args: Option<glib::Variant>) {
        let ctx = Rc::clone(self);
        glib::spawn_future_local(async move {
            if let Err(e) = ctx.daemon.call(method, args).await {
                ctx.toast(&e);
            }
        });
    }
}

/// A decoded image as plain bytes, so it can be made on a worker thread and turned into a
/// texture on the UI thread.
pub struct Decoded {
    bytes: Vec<u8>,
    width: i32,
    height: i32,
    rowstride: usize,
    alpha: bool,
}

impl Decoded {
    fn from_pixbuf(pixbuf: &Pixbuf) -> Self {
        Self {
            bytes: pixbuf.read_pixel_bytes().to_vec(),
            width: pixbuf.width(),
            height: pixbuf.height(),
            rowstride: pixbuf.rowstride() as usize,
            alpha: pixbuf.has_alpha(),
        }
    }

    pub fn into_texture(self) -> gdk::Texture {
        let format = if self.alpha {
            gdk::MemoryFormat::R8g8b8a8
        } else {
            gdk::MemoryFormat::R8g8b8
        };
        gdk::MemoryTexture::new(
            self.width,
            self.height,
            format,
            &glib::Bytes::from_owned(self.bytes),
            self.rowstride,
        )
        .upcast()
    }
}

/// Decode a file, scaled down to fit in `width` x `height` (keeping its shape). Blocking:
/// call it from `gio::spawn_blocking`.
pub fn decode_file(path: &Path, width: i32, height: i32) -> Result<Decoded, String> {
    Pixbuf::from_file_at_scale(path, width, height, true)
        .map(|p| Decoded::from_pixbuf(&p))
        .map_err(|e| e.to_string())
}

/// Decode image bytes (JPEG, PNG, WebP, ...). Blocking.
pub fn decode_bytes(data: &[u8]) -> Result<Decoded, String> {
    let loader = PixbufLoader::new();
    loader.write(data).map_err(|e| e.to_string())?;
    loader.close().map_err(|e| e.to_string())?;
    loader
        .pixbuf()
        .map(|p| Decoded::from_pixbuf(&p))
        .ok_or_else(|| "could not decode the image".to_string())
}

/// Run blocking work on a worker thread and wait for it without freezing the UI.
pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    gtk::gio::spawn_blocking(work)
        .await
        .expect("worker thread panicked")
}

pub fn file_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}
