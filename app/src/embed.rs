//! igcore's [`Embed`] implemented with igimg (decode and the model input)
//! and igembed (the model). The two crates know nothing of each other or
//! of igcore; this is the only place they meet.

use std::path::Path;

use igcore::scan::{Embed, Embedded};
use igembed::Embedder;

/// The model behind igcore's scan.
pub struct ModelEmbed {
    embedder: Embedder,
}

impl ModelEmbed {
    /// A pool of `sessions` model sessions (created on first use).
    pub fn new(sessions: usize) -> Self {
        Self {
            embedder: Embedder::new(sessions),
        }
    }

    /// The pool size.
    pub fn sessions(&self) -> usize {
        self.embedder.size()
    }

    /// Builds the first session now, so a broken runtime fails the
    /// analysis once instead of every file.
    pub fn warm_up(&self) -> Result<(), String> {
        self.embedder.warm_up()
    }
}

impl Embed for ModelEmbed {
    fn embed(&self, path: &Path) -> Result<Embedded, String> {
        let p = igimg::preprocess(path)?;
        let vector = self.embedder.embed(&p.tensor)?;
        Ok(Embedded {
            vector,
            width: p.width,
            height: p.height,
            format: p.format,
        })
    }
}
