//! Ports of tests/Unit/Services/Network/{NetworkTest,SafeHttpTest}.php and
//! tests/Unit/Rules/{SafeUrlTest,HasAudioContentTypeTest}.php.

mod has_audio_content_type;
#[allow(clippy::module_inception)]
mod network;
mod safe_http;
mod safe_url;
mod support;
