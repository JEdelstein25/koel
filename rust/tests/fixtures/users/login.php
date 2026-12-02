<?php

/**
 * The legacy app's side of rust/tests/it/users.rs, run inside the legacy checkout against the
 * test's database.
 *
 *   php login.php EMAIL PASSWORD SUBSONIC_API_KEY
 *
 * Signs in with POST /api/me and pings /rest/ping with the Subsonic API key (as `apiKey`, and as
 * `u` with a salted token), all through PHP's HTTP kernel, and prints
 * {"login": status, "token": bool, "ping_api_key": status, "ping_token": status}, where a ping's
 * status is the Subsonic response's "ok" or its error code.
 */

use Illuminate\Contracts\Console\Kernel as ConsoleKernel;
use Illuminate\Contracts\Http\Kernel as HttpKernel;
use Illuminate\Http\Request;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(ConsoleKernel::class)->bootstrap();

[, $email, $password, $key] = $argv;
$kernel = $app->make(HttpKernel::class);

$send = static function (Request $request) use ($app, $kernel): array {
    $app['auth']->forgetGuards();
    $response = $kernel->handle($request);

    return [$response->getStatusCode(), json_decode($response->getContent(), true)];
};

[$status, $login] = $send(Request::create(
    '/api/me',
    'POST',
    server: [
        'HTTP_ACCEPT' => 'application/json',
        'CONTENT_TYPE' => 'application/json',
    ],
    content: json_encode(['email' => $email, 'password' => $password]),
));

$ping = static function (array $auth) use ($send): string|int {
    [, $body] = $send(Request::create('/rest/ping.view', 'GET', [
        ...$auth,
        'f' => 'json',
        'c' => 'koel-test',
        'v' => '1.16.1',
    ]));
    $body = $body['subsonic-response'];

    return $body['status'] === 'ok' ? 'ok' : $body['error']['code'];
};

echo
    json_encode([
        'login' => $status,
        'token' => is_string($login['token'] ?? null),
        'ping_api_key' => $ping(['apiKey' => $key]),
        'ping_token' => $ping(['u' => $email, 't' => md5($key . 'koelsalt'), 's' => 'koelsalt']),
    ])
;
