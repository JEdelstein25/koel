//! 422 bodies in koel's wording: each case fails one rule on a Rust test route and must return the
//! exact body PHP returned for the same input, recorded in tests/fixtures/validation/php-bodies.json
//! by tests/fixtures/validation/generate.php.

use laravel::hash::Password;
use laravel::http::UploadedFile;
use laravel::http::client::Attachment;
use laravel::testing::prelude::*;
use laravel::validation::{Field, InvalidInput, Message, Rule, RuleError, Rules, Valid, ValidationRule};
use serde::Deserialize;
use serde_json::{Map, Value};

use app::http::validation::koel_body;
use app::rules::Size;

/// PHP rules with no Laravel Rust rule, and no koel route that needs them.
const WITHOUT_RUST_RULE: &[&str] = &[
    "active_url",
    "uploaded",
    "between.file",
    "between.string",
    "between.array",
];

#[derive(Deserialize)]
struct Case {
    name: String,
    input: Map<String, Value>,
    files: Map<String, Value>,
    status: u16,
    body: String,
}

fn cases() -> Vec<Case> {
    serde_json::from_str(include_str!("../fixtures/validation/php-bodies.json")).expect("the fixture is JSON")
}

/// The Rust rules for a case that validates JSON with `Rules`.
fn rules(case: &str) -> Option<Rules> {
    let rules = Rules::new();
    let rules = match case {
        "accepted" => rules.field("terms", [Rule::accepted()]),
        "after" => rules.field("ends_on", [Rule::after("starts_on")]),
        "after:today" => rules.field("starts_on", [Rule::after_today()]),
        "alpha" => rules.field("name", [Rule::alpha()]),
        "alpha_dash" => rules.field("name", [Rule::alpha_dash()]),
        "alpha_num" => rules.field("name", [Rule::alpha_num()]),
        "before" => rules.field("starts_on", [Rule::before("ends_on")]),
        "before:today" => rules.field("born_on", [Rule::before_today()]),
        "confirmed" => rules.field("password", [Rule::confirmed()]),
        "date" => rules.field("released_on", [Rule::date()]),
        "date_format" => rules.field("released_on", [Rule::date_format(["%Y-%m-%d"]).unwrap()]),
        "different" => rules.field("new_password", [Rule::different("password")]),
        "digits" => rules.field("pin", [Rule::digits(4)]),
        "digits_between" => rules.field("pin", [Rule::digits_between(4, 6)]),
        "email" => rules.field("email", [Rule::email()]),
        "filled" => rules.field("name", [Rule::filled()]),
        "in" => rules.field("type", [Rule::one_of(["song", "album"])]),
        "ip" => rules.field("address", [Rule::ip()]),
        "json" => rules.field("payload", [Rule::json()]),
        "not_in" => rules.field("type", [Rule::not_one_of(["song", "album"])]),
        "regex" => rules.field("code", [Rule::regex(r"\A[a-z]+\z").unwrap()]),
        "required" => rules.field("name", [Rule::required()]),
        "required_if" => rules.field("url", [Rule::required_if("kind", "url")]),
        "required_unless" => rules.field("url", [Rule::required_unless("kind", "file")]),
        "required_with" => rules.field("url", [Rule::required_with(["kind"])]),
        "required_with_all" => rules.field("url", [Rule::required_with_all(["kind", "name"])]),
        "required_without" => rules.field("url", [Rule::required_without(["path"])]),
        "required_without_all" => rules.field("url", [Rule::required_without_all(["path", "name"])]),
        "same" => rules.field("password_confirmation", [Rule::same("password")]),
        "string" => rules.field("name", [Rule::string()]),
        "timezone" => rules.field("timezone", [Rule::timezone()]),
        "url" => rules.field("url", [Rule::url(Vec::<String>::new())]),
        "between.numeric" => rules.field("rating", [Rule::between(1, 5)]),
        "max.numeric" => rules.field("volume", [Rule::max_value(10)]),
        "max.string" => rules.field("name", [Rule::max_length(3)]),
        "max.array" => rules.field("songs", [Rule::max_items(1)]),
        "min.numeric" => rules.field("volume", [Rule::min_value(1)]),
        "min.string" => rules.field("name", [Rule::min_length(3)]),
        "min.array" => rules.field("songs", [Rule::min_items(2)]),
        "size.numeric" => rules.field("gain", [Rule::custom(Size(10))]),
        "size.string" => rules.field("code", [Rule::custom(Size(4))]),
        "size.array" => rules.field("gains", [Rule::custom(Size(10))]),
        "ipv6" => rules.field("address", [Rule::ipv6()]),
        "present" => rules.field("songs", [Rule::present()]),
        "prohibits" => rules.field("url", [Rule::prohibits(["path", "name"])]),
        "starts_with" => rules.field("url", [Rule::starts_with(["http://", "https://"])]),
        "uuid" => rules.field("id", [Rule::uuid(None)]),
        "attribute.snake_case" => rules.field("first_name", [Rule::required()]),
        "attribute.camel_case" => rules.field("firstName", [Rule::string()]),
        "attribute.list_item" => rules.each_value("song_ids", [Rule::string()]),
        "attribute.nested" => rules.field("user.display_name", [Rule::string()]),
        "summary.two" => rules
            .field("email", [Rule::required(), Rule::email()])
            .field("password", [Rule::required()]),
        "summary.three" => rules
            .field("email", [Rule::email(), Rule::max_length(3)])
            .field("password", [Rule::required()]),
        "summary.non_ascii" => rules.field("url", [Rule::required_if("artist", "Sigur Rós")]),
        _ => return None,
    };
    Some(rules)
}

// The cases whose rules come from a field's type, or check an upload or the database...

#[laravel::input]
#[validate(anyone)]
struct Tags {
    tags: Vec<String>,
}

#[laravel::input]
#[validate(anyone)]
struct Enabled {
    enabled: bool,
}

#[laravel::input]
#[validate(anyone)]
struct Year {
    year: i64,
}

#[laravel::input]
#[validate(anyone)]
struct Volume {
    volume: f64,
}

#[derive(Clone, Copy, Debug, serde::Serialize, Deserialize, laravel::Enum)]
#[serde(rename_all = "kebab-case")]
enum FavoriteableType {
    Playable,
    Album,
    Artist,
    Podcast,
    RadioStation,
}

#[laravel::input]
#[validate(anyone)]
struct Favoriteable {
    r#type: FavoriteableType,
}

#[laravel::input]
#[validate(anyone)]
struct NewPassword {
    #[validate(password(min = 6))]
    password: Password,
}

#[laravel::input]
#[validate(anyone)]
struct ExistingEmail {
    #[validate(exists("users", "email"))]
    email: String,
}

#[laravel::input]
#[validate(anyone)]
struct NewMigration {
    #[validate(unique("migrations", "migration"))]
    migration: String,
}

#[laravel::input]
#[validate(anyone)]
struct Image {
    #[validate(image)]
    cover: UploadedFile,
}

#[laravel::input]
#[validate(anyone)]
struct Mimes {
    #[validate(mimes("png", "jpg"))]
    cover: UploadedFile,
}

#[laravel::input]
#[validate(anyone)]
struct File {
    #[validate(file)]
    cover: UploadedFile,
}

#[laravel::input]
#[validate(anyone)]
struct MaxFile {
    #[validate(max_kilobytes(1))]
    cover: UploadedFile,
}

#[laravel::input]
#[validate(anyone)]
struct MinFile {
    #[validate(min_kilobytes(2))]
    cover: UploadedFile,
}

#[laravel::input]
#[validate(anyone)]
struct SizeFile {
    #[validate(Size(2))]
    cover: UploadedFile,
}

const TYPED: &[&str] = &[
    "array",
    "boolean",
    "integer",
    "numeric",
    "enum",
    "password.min",
    "exists",
    "unique",
    "image",
    "mimes",
    "file",
    "max.file",
    "min.file",
    "size.file",
];

fn path(case: &str) -> String {
    format!("/test/validation/{}", case.replace([':', '.'], "-"))
}

fn test_routes(route: &mut Router) {
    for case in cases() {
        let Some(rules) = rules(&case.name).map(std::sync::Arc::new) else {
            continue;
        };
        route.post(
            &path(&case.name),
            async move |request: Request| -> laravel::Result<StatusCode> {
                rules.validate(&request.json::<Map<String, Value>>()?).await?;
                Ok(StatusCode::NO_CONTENT)
            },
        );
    }

    let ok = StatusCode::NO_CONTENT;
    route.post(&path("array"), async move |_: Valid<Tags>| ok);
    route.post(&path("boolean"), async move |_: Valid<Enabled>| ok);
    route.post(&path("integer"), async move |_: Valid<Year>| ok);
    route.post(&path("numeric"), async move |_: Valid<Volume>| ok);
    route.post(&path("enum"), async move |_: Valid<Favoriteable>| ok);
    route.post(&path("password.min"), async move |_: Valid<NewPassword>| ok);
    route.post(&path("exists"), async move |_: Valid<ExistingEmail>| ok);
    route.post(&path("unique"), async move |_: Valid<NewMigration>| ok);
    route.post(&path("image"), async move |_: Valid<Image>| ok);
    route.post(&path("mimes"), async move |_: Valid<Mimes>| ok);
    route.post(&path("file"), async move |_: Valid<File>| ok);
    route.post(&path("max.file"), async move |_: Valid<MaxFile>| ok);
    route.post(&path("min.file"), async move |_: Valid<MinFile>| ok);
    route.post(&path("size.file"), async move |_: Valid<SizeFile>| ok);
}

fn testing() -> Application {
    app::testing::configure()
        .with_routing(|routing, _| {
            routing.api(test_routes);
        })
        .create()
}

#[laravel::test(app = testing)]
async fn bodies_match_php_for_every_rule(app: Application) {
    let mut mismatches = Vec::new();

    for case in cases() {
        let has_rust_rule = rules(&case.name).is_some() || TYPED.contains(&case.name.as_str());
        assert_ne!(
            has_rust_rule,
            WITHOUT_RUST_RULE.contains(&case.name.as_str()),
            "{}: list the case's Rust rule, or why it has none",
            case.name
        );
        if !has_rust_rule {
            continue;
        }

        let request = app
            .post(format!("/api{}", path(&case.name)))
            .header("accept", "application/json");
        let response = if case.files.is_empty() {
            request.json(Value::Object(case.input.clone())).await
        } else {
            let mut request = request;
            for (field, file) in &case.files {
                let name = file[0].as_str().unwrap();
                let kilobytes = usize::try_from(file[1].as_u64().unwrap()).unwrap();
                request = request.attach(field, Attachment::fake(name, kilobytes));
            }
            request.await
        };

        if response.status().as_u16() != case.status || response.text() != case.body {
            mismatches.push(format!(
                "{}\n  PHP:  {} {}\n  Rust: {} {}",
                case.name,
                case.status,
                case.body,
                response.status().as_u16(),
                response.text()
            ));
        }
    }

    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
}

/// A built-in rule, the values of its message's placeholders, and koel's message.
type TemplateCase = (&'static str, &'static [(&'static str, &'static str)], &'static str);

/// Rejects every value with a built-in rule's message, as the rule itself renders it.
struct Renders(Message);

impl ValidationRule for Renders {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        Err(field.reject(self.0.clone()))
    }

    fn implicit(&self) -> bool {
        true
    }
}

/// Fails when Laravel Rust words a rule the rewrite relies on differently from the template it
/// matches, because the rule's message then stays in Laravel Rust's wording.
#[laravel::test]
async fn every_rewritten_template_is_laravel_rusts() {
    let cases: &[TemplateCase] = &[
        ("accepted", &[], "The song title must be accepted."),
        (
            "after",
            &[("date", "starts on")],
            "The song title must be a date after starts on.",
        ),
        ("after_today", &[], "The song title must be a date after today."),
        (
            "after_or_equal",
            &[("date", "starts on")],
            "The song title field must be a date after or equal to starts on.",
        ),
        (
            "today_or_after",
            &[],
            "The song title field must be a date after or equal to today.",
        ),
        ("alpha", &[], "The song title may only contain letters."),
        (
            "alpha_dash",
            &[],
            "The song title may only contain letters, numbers, and dashes.",
        ),
        ("alpha_num", &[], "The song title may only contain letters and numbers."),
        ("array", &[], "The song title must be an array."),
        (
            "before",
            &[("date", "ends on")],
            "The song title must be a date before ends on.",
        ),
        ("before_today", &[], "The song title must be a date before today."),
        (
            "before_or_equal",
            &[("date", "ends on")],
            "The song title field must be a date before or equal to ends on.",
        ),
        (
            "today_or_before",
            &[],
            "The song title field must be a date before or equal to today.",
        ),
        (
            "between",
            &[("min", "-2.5"), ("max", "5")],
            "The song title must be between -2.5 and 5.",
        ),
        ("confirmed", &[], "The song title confirmation does not match."),
        ("date", &[], "The song title is not a valid date."),
        ("datetime", &[], "The song title is not a valid date."),
        (
            "date_format",
            &[("format", "%d/%m/%Y %H:%M:%S, %Y")],
            "The song title does not match the format d/m/Y H:i:s, Y.",
        ),
        (
            "different",
            &[("other", "artist name")],
            "The song title and artist name must be different.",
        ),
        ("digits", &[("digits", "4")], "The song title must be 4 digits."),
        (
            "digits_between",
            &[("min", "4"), ("max", "6")],
            "The song title must be between 4 and 6 digits.",
        ),
        ("email", &[], "The song title must be a valid email address."),
        ("filled", &[], "The song title field is required."),
        ("image", &[], "The song title must be an image."),
        ("integer", &[], "The song title must be an integer."),
        ("ip", &[], "The song title must be a valid IP address."),
        ("json", &[], "The song title must be a valid JSON string."),
        (
            "max_value",
            &[("max", "10")],
            "The song title may not be greater than 10.",
        ),
        (
            "max_kilobytes",
            &[("max", "10")],
            "The song title may not be greater than 10 kilobytes.",
        ),
        (
            "max_length",
            &[("max", "10")],
            "The song title may not be greater than 10 characters.",
        ),
        (
            "max_bytes",
            &[("max", "10")],
            "The song title field must not be greater than 10 bytes.",
        ),
        (
            "max_items",
            &[("max", "10")],
            "The song title may not have more than 10 items.",
        ),
        (
            "max_digits",
            &[("max", "10")],
            "The song title field must not have more than 10 digits.",
        ),
        (
            "mimes",
            &[("values", "png, jpg")],
            "The song title must be a file of type: png, jpg.",
        ),
        ("min_value", &[("min", "1")], "The song title must be at least 1."),
        (
            "min_kilobytes",
            &[("min", "1")],
            "The song title must be at least 1 kilobytes.",
        ),
        (
            "min_length",
            &[("min", "1")],
            "The song title must be at least 1 characters.",
        ),
        (
            "min_items",
            &[("min", "1")],
            "The song title must have at least 1 items.",
        ),
        (
            "min_digits",
            &[("min", "1")],
            "The song title field must have at least 1 digits.",
        ),
        ("numeric", &[], "The song title must be a number."),
        ("regex", &[], "The song title format is invalid."),
        (
            "required_with_all",
            &[("values", "kind / name")],
            "The song title field is required when kind / name is present.",
        ),
        (
            "required_without_all",
            &[("values", "kind / name")],
            "The song title field is required when none of kind / name are present.",
        ),
        (
            "same",
            &[("other", "artist name")],
            "The song title and artist name must match.",
        ),
        ("string", &[], "The song title must be a string."),
        ("timezone", &[], "The song title must be a valid zone."),
        ("url", &[], "The song title format is invalid."),
    ];

    for (rule, parameters, koel) in cases {
        let message = parameters
            .iter()
            .fold(Message::rule(rule), |message, (name, value)| message.with(name, *value));
        let rules = Rules::new().field("song_title", [Rule::custom(Renders(message))]);
        let Err(laravel::validation::ValidationError::Invalid(errors)) = rules.validate(&Map::new()).await else {
            panic!("{rule}: the rule rejects every value");
        };

        let body: Value = serde_json::from_str(&koel_body(&errors)).unwrap();
        assert_eq!(body["errors"]["song_title"][0], *koel, "{rule}");
    }
}

/// A feature's own message stays as it is, even next to one that's rewritten.
#[test]
fn messages_from_no_template_stay() {
    let errors = InvalidInput::new()
        .with("url", "Couldn't find this podcast's feed on Apple Podcasts.")
        .with("url", "The url field must be a valid URL.")
        .with("email", "The e-mail address field must be a valid email address.");

    assert_eq!(
        koel_body(&errors),
        r#"{"message":"Couldn't find this podcast's feed on Apple Podcasts. (and 2 more errors)","errors":{"url":["Couldn't find this podcast's feed on Apple Podcasts.","The url format is invalid."],"email":["The e-mail address field must be a valid email address."]}}"#
    );
}
