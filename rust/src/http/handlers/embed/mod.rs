//! The embed controllers (`App\Http\Controllers\API\Embed`) and `StreamEmbedController`.

mod embeds;
mod options;
mod stream;

pub use embeds::{payload, resolve};
pub use options::encrypt_options;
pub use stream::show as stream;
