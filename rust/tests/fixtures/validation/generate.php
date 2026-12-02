<?php

/**
 * Records the 422 bodies the PHP app returns for one failing rule at a time, for
 * tests/validation_messages.rs.
 *
 *     php tests/fixtures/validation/generate.php /home/user/workspace/koel-legacy \
 *         > tests/fixtures/validation/php-bodies.json
 *
 * Each case registers a test route that validates the request with the case's rules, then sends it
 * the case's input as JSON (or as a multipart form when the case has files) through the legacy
 * app's HTTP kernel, with koel's resources/lang/en/validation.php. A file is
 * `[name, kilobytes]` filled with zero bytes, or `[name, kilobytes, upload error]`. `unique` checks
 * the `migrations` table, which every koel database has.
 */

use Illuminate\Contracts\Http\Kernel;
use Illuminate\Http\Request;
use Illuminate\Http\UploadedFile;
use Illuminate\Support\Facades\Route;

$legacy = rtrim($argv[1] ?? '', '/');

if (!is_file("$legacy/bootstrap/app.php")) {
    fwrite(STDERR, "Usage: php generate.php <legacy app directory>\n");
    exit(1);
}

require "$legacy/vendor/autoload.php";

set_exception_handler(static function (Throwable $e): never {
    fwrite(STDERR, (string) $e);
    exit(1);
});

putenv('LOG_CHANNEL=null');
$_ENV['LOG_CHANNEL'] = 'null';
$_SERVER['LOG_CHANNEL'] = 'null';

$migration = '2014_10_12_000000_create_users_table';

// [name, rules, input, files]
$cases = [
    // The 40 rules with a string message in koel's validation.php...
    ['accepted', ['terms' => 'accepted'], ['terms' => 'no']],
    ['active_url', ['website' => 'active_url'], ['website' => 'nope']],
    ['after', ['ends_on' => 'after:starts_on'], ['starts_on' => '2024-02-02', 'ends_on' => '2024-02-01']],
    ['after:today', ['starts_on' => 'after:today'], ['starts_on' => '2000-01-01']],
    ['alpha', ['name' => 'alpha'], ['name' => 'a1']],
    ['alpha_dash', ['name' => 'alpha_dash'], ['name' => 'a b']],
    ['alpha_num', ['name' => 'alpha_num'], ['name' => 'a-b']],
    ['array', ['tags' => 'array'], ['tags' => 'rock']],
    ['before', ['starts_on' => 'before:ends_on'], ['starts_on' => '2024-02-02', 'ends_on' => '2024-02-01']],
    ['before:today', ['born_on' => 'before:today'], ['born_on' => '2999-01-01']],
    ['boolean', ['enabled' => 'boolean'], ['enabled' => 'maybe']],
    ['confirmed', ['password' => 'confirmed'], ['password' => 'secret', 'password_confirmation' => 'other']],
    ['date', ['released_on' => 'date'], ['released_on' => 'nope']],
    ['date_format', ['released_on' => 'date_format:Y-m-d'], ['released_on' => '02/01/2024']],
    ['different', ['new_password' => 'different:password'], ['password' => 'same', 'new_password' => 'same']],
    ['digits', ['pin' => 'digits:4'], ['pin' => '12']],
    ['digits_between', ['pin' => 'digits_between:4,6'], ['pin' => '12']],
    ['email', ['email' => 'email'], ['email' => 'nope']],
    ['exists', ['email' => 'exists:users,email'], ['email' => 'nobody@example.com']],
    ['filled', ['name' => 'filled'], ['name' => '']],
    ['image', ['cover' => 'image'], [], ['cover' => ['cover.txt', 1]]],
    ['in', ['type' => 'in:song,album'], ['type' => 'artist']],
    ['integer', ['year' => 'integer'], ['year' => 'soon']],
    ['ip', ['address' => 'ip'], ['address' => 'nope']],
    ['json', ['payload' => 'json'], ['payload' => '{']],
    ['mimes', ['cover' => 'mimes:png,jpg'], [], ['cover' => ['cover.txt', 1]]],
    ['not_in', ['type' => 'not_in:song,album'], ['type' => 'song']],
    ['numeric', ['volume' => 'numeric'], ['volume' => 'loud']],
    ['regex', ['code' => 'regex:/^[a-z]+$/'], ['code' => 'A1']],
    ['required', ['name' => 'required'], []],
    ['required_if', ['url' => 'required_if:kind,url'], ['kind' => 'url']],
    ['required_unless', ['url' => 'required_unless:kind,file'], ['kind' => 'url']],
    ['required_with', ['url' => 'required_with:kind'], ['kind' => 'url']],
    ['required_with_all', ['url' => 'required_with_all:kind,name'], ['kind' => 'url', 'name' => 'x']],
    ['required_without', ['url' => 'required_without:path'], []],
    ['required_without_all', ['url' => 'required_without_all:path,name'], []],
    ['same', ['password_confirmation' => 'same:password'], ['password' => 'a', 'password_confirmation' => 'b']],
    ['string', ['name' => 'string'], ['name' => 123]],
    ['timezone', ['timezone' => 'timezone'], ['timezone' => 'Nowhere/City']],
    ['unique', ['migration' => 'unique:migrations,migration'], ['migration' => $migration]],
    ['uploaded', ['cover' => 'file'], [], ['cover' => ['cover.png', 1, UPLOAD_ERR_INI_SIZE]]],
    ['url', ['url' => 'url'], ['url' => 'nope']],

    // ...the size rules' variants...
    ['between.numeric', ['rating' => 'numeric|between:1,5'], ['rating' => 9]],
    ['between.file', ['cover' => 'file|between:2,3'], [], ['cover' => ['cover.png', 1]]],
    ['between.string', ['name' => 'between:2,3'], ['name' => 'abcd']],
    ['between.array', ['songs' => 'array|between:2,3'], ['songs' => ['a']]],
    ['max.numeric', ['volume' => 'numeric|max:10'], ['volume' => 11]],
    ['max.file', ['cover' => 'file|max:1'], [], ['cover' => ['cover.png', 2]]],
    ['max.string', ['name' => 'max:3'], ['name' => 'abcd']],
    ['max.array', ['songs' => 'array|max:1'], ['songs' => ['a', 'b']]],
    ['min.numeric', ['volume' => 'numeric|min:1'], ['volume' => 0]],
    ['min.file', ['cover' => 'file|min:2'], [], ['cover' => ['cover.png', 1]]],
    ['min.string', ['name' => 'min:3'], ['name' => 'ab']],
    ['min.array', ['songs' => 'array|min:2'], ['songs' => ['a']]],
    ['size.numeric', ['gain' => 'numeric|size:10'], ['gain' => 9]],
    ['size.file', ['cover' => 'file|size:2'], [], ['cover' => ['cover.png', 1]]],
    ['size.string', ['code' => 'size:4'], ['code' => 'abc']],
    ['size.array', ['gains' => 'array|size:10'], ['gains' => [1, 2]]],

    // ...the rules koel's Form Requests use whose message is Laravel's, not koel's...
    ['enum', ['type' => [Illuminate\Validation\Rule::enum(App\Enums\FavoriteableType::class)]], ['type' => 'song']],
    ['file', ['cover' => 'file'], ['cover' => 'nope']],
    ['ipv6', ['address' => 'ipv6'], ['address' => '127.0.0.1']],
    ['password.min', ['password' => [Illuminate\Validation\Rules\Password::min(6)]], ['password' => 'abc']],
    ['present', ['songs' => 'present'], []],
    ['prohibits', ['url' => 'prohibits:path,name'], ['url' => 'x', 'path' => 'y']],
    ['starts_with', ['url' => 'starts_with:http://,https://'], ['url' => 'ftp://x']],
    ['uuid', ['id' => 'uuid'], ['id' => 'nope']],

    // ...and how attributes, nested fields, and the summary render.
    ['attribute.snake_case', ['first_name' => 'required'], []],
    ['attribute.camel_case', ['firstName' => 'string'], ['firstName' => 1]],
    ['attribute.list_item', ['song_ids.*' => 'string'], ['song_ids' => [1]]],
    ['attribute.nested', ['user.display_name' => 'string'], ['user' => ['display_name' => 1]]],
    ['summary.two', ['email' => 'required|email', 'password' => 'required'], ['email' => 'nope']],
    ['summary.three', ['email' => 'email|max:3', 'password' => 'required'], ['email' => 'nope']],
    ['summary.non_ascii', ['url' => 'required_if:artist,Sigur Rós'], ['artist' => 'Sigur Rós']],
];

$app = require "$legacy/bootstrap/app.php";
$kernel = $app->make(Kernel::class);
$app->instance('request', Request::create('/'));
$kernel->bootstrap();

$out = [];
foreach ($cases as $index => [$name, $rules]) {
    $input = $cases[$index][2] ?? [];
    $files = $cases[$index][3] ?? [];
    $uri = "/__validation/$index";
    Route::post($uri, static function (Request $request) use ($rules): string {
        $request->validate($rules);

        return 'valid';
    });
    $app['router']->getRoutes()->refreshNameLookups();

    $server = ['HTTP_ACCEPT' => 'application/json'];
    if ($files === []) {
        $request = Request::create(
            $uri,
            'POST',
            [],
            [],
            [],
            $server + ['CONTENT_TYPE' => 'application/json'],
            json_encode($input),
        );
    } else {
        $uploads = [];
        foreach ($files as $field => $file) {
            $upload = UploadedFile::fake()->create($file[0], $file[1]);
            $uploads[$field] = isset($file[2])
                ? new UploadedFile($upload->getPathname(), $file[0], null, $file[2], true)
                : $upload;
        }
        $request = Request::create($uri, 'POST', $input, [], $uploads, $server);
    }

    $response = $kernel->handle($request);
    $out[] = [
        'name' => $name,
        'input' => (object) $input,
        'files' => (object) $files,
        'status' => $response->getStatusCode(),
        'body' => $response->getContent(),
    ];
}

echo json_encode($out, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE), "\n";
