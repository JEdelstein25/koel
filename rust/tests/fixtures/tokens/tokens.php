<?php

/**
 * The legacy app's side of rust/tests/auth_tokens.rs, run inside the legacy checkout against the
 * test's database.
 *
 *   php tokens.php issue   Issues a composite token for admin@koel.test with TokenManager and prints
 *                          {"token", "audio-token", "rows"}, with the token rows as PHP stored them.
 *                          Run against a copy of the php-final koel.sqlite, its output is
 *                          php-tokens.json:
 *                            cp rust/tests/fixtures/php-final/koel.sqlite /tmp/tokens.sqlite
 *                            cd ../koel-legacy && DB_CONNECTION=sqlite DB_DATABASE=/tmp/tokens.sqlite \
 *                              CACHE_DRIVER=array php ../repo/rust/tests/fixtures/tokens/tokens.php issue
 *   php tokens.php get     Reads [{"path", "token"}] on stdin and sends each GET through PHP's HTTP
 *                          kernel with the token as its bearer token (when set), printing
 *                          [{"status", "email"}] with the email of the user /api/me returns.
 */

use App\Models\User;
use App\Services\Auth\TokenManager;
use Illuminate\Contracts\Console\Kernel as ConsoleKernel;
use Illuminate\Contracts\Http\Kernel as HttpKernel;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\DB;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(ConsoleKernel::class)->bootstrap();

echo json_encode(match ($argv[1]) {
    'issue' => issue(),
    'get' => get($app, json_decode(stream_get_contents(STDIN), true)),
}, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES);

function issue(): array
{
    $user = User::query()->where('email', 'admin@koel.test')->firstOrFail();
    $token = app(TokenManager::class)->createCompositeToken($user)->toArray();

    $token['rows'] = DB::table('personal_access_tokens')
        ->where('tokenable_id', $user->id)
        ->orderBy('id')
        ->get(['id', 'tokenable_type', 'tokenable_id', 'name', 'token', 'abilities'])
        ->all();

    return $token;
}

function get($app, array $requests): array
{
    $kernel = $app->make(HttpKernel::class);

    return array_map(
        static function (array $request) use ($app, $kernel): array {
            $server = ['HTTP_ACCEPT' => 'application/json'];

            if ($request['token'] ?? null) {
                $server['HTTP_AUTHORIZATION'] = 'Bearer ' . $request['token'];
            }

            // Each request finds its user afresh...
            $app['auth']->forgetGuards();
            $response = $kernel->handle(Request::create($request['path'], 'GET', server: $server));

            return [
                'status' => $response->getStatusCode(),
                'email' => json_decode($response->getContent(), true)['email'] ?? null,
            ];
        },
        $requests,
    );
}
