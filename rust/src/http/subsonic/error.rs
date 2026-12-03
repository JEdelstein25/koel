//! Subsonic errors (app/Exceptions/Subsonic) and the mapping of other errors to Subsonic codes
//! (`SubsonicAwareErrorRenderer`). Every Subsonic error answers HTTP 200 with the code in the body.

use laravel::validation::InvalidInput;

/// A koel-owned error with a Subsonic code and message, PHP's `SubsonicThrowable`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubsonicError {
    pub code: u16,
    pub message: String,
}

impl SubsonicError {
    pub fn new(code: u16, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// `GenericErrorException`: code 0.
    pub fn generic(message: Option<&str>) -> Self {
        Self::new(0, message.unwrap_or("A generic error occurred."))
    }

    /// `RequiredParameterMissingException`: code 10.
    pub fn required_parameter_missing(message: Option<&str>) -> Self {
        Self::new(10, message.unwrap_or("Required parameter is missing."))
    }

    /// `InvalidCredentialsException`: code 40.
    pub fn invalid_credentials(message: Option<&str>) -> Self {
        Self::new(40, message.unwrap_or("Wrong username or password."))
    }

    /// `DataNotFoundException`: code 70.
    pub fn data_not_found(message: Option<&str>) -> Self {
        Self::new(70, message.unwrap_or("The requested data was not found."))
    }

    /// `UnsupportedAlbumListTypeException`: a generic error naming the type.
    pub fn unsupported_album_list_type(list_type: &str) -> Self {
        Self::generic(Some(&format!("Unsupported album list type: {list_type}")))
    }
}

impl std::fmt::Display for SubsonicError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for SubsonicError {}

/// The Subsonic error an error renders as under `rest/*`, or `None` for an error that renders as
/// it would elsewhere (PHP's other exceptions fall through to Laravel's normal 500). As in PHP,
/// which turns `ModelNotFoundException` into a `NotFoundHttpException` and an authorization
/// failure into an `AccessDeniedHttpException` before its renderers run, any 404 is code 70, any
/// 403 code 50, and any validation error code 10.
pub fn subsonic_error_for(error: &laravel::Error) -> Option<SubsonicError> {
    if let Some(error) = error.downcast_ref::<SubsonicError>() {
        return Some(error.clone());
    }
    if error.is::<InvalidInput>() {
        return Some(SubsonicError::required_parameter_missing(None));
    }
    // `OperationNotApplicableForSmartPlaylistException`, a `SubsonicThrowable`.
    if error.is::<crate::services::playlist_service::OperationNotApplicableForSmartPlaylist>() {
        return Some(SubsonicError::generic(Some(
            "Operation is not applicable to smart playlists.",
        )));
    }

    match error.status().as_u16() {
        403 => Some(SubsonicError::new(
            50,
            "User is not authorized for the given operation.",
        )),
        404 => Some(SubsonicError::data_not_found(None)),
        _ => None,
    }
}
