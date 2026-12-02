koel's error pages as PHP renders them (resources/views/errors), recorded from the legacy app:

- `503.html`: `view('errors.503')->render()`
- `404.html`: `view('errors.404', ['exception' => new Exception("No query results for model [App\Models\Song] <a&b's>")])->render()`

`rust/tests/it/app_shell.rs` requires Rust's views to render the same bytes.
