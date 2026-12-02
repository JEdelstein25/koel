<?php

/**
 * The legacy app's side of rust/tests/acl.rs, run inside the legacy checkout against the test's
 * database.
 *
 *   php users.php CACHE_DIR   Sends GET /api/users through PHP's HTTP kernel as admin@koel.test
 *                             and prints [{"email", "role", "is_admin", "permissions"}] for each
 *                             user listed, plus GET /api/me's "abilities" for user@koel.test.
 *                             spatie's permission cache lives in a file store under CACHE_DIR, so
 *                             a second run reads the permissions the first one cached.
 */

use App\Models\User;
use Illuminate\Contracts\Console\Kernel as ConsoleKernel;
use Illuminate\Contracts\Http\Kernel as HttpKernel;
use Illuminate\Http\Request;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(ConsoleKernel::class)->bootstrap();

config([
    'cache.stores.permission-test' => ['driver' => 'file', 'path' => $argv[1]],
    'permission.cache.store' => 'permission-test',
]);
// The registrar picked its store when the app booted.
$app->forgetInstance(Spatie\Permission\PermissionRegistrar::class);

$kernel = $app->make(HttpKernel::class);

$get = static function (string $email, string $path) use ($app, $kernel): array {
    $app['auth']->forgetGuards();
    $token = User::query()->where('email', $email)->firstOrFail()->createToken('acl-test')->plainTextToken;
    $response = $kernel->handle(Request::create($path, 'GET', server: [
        'HTTP_ACCEPT' => 'application/json',
        'HTTP_AUTHORIZATION' => "Bearer $token",
    ]));

    return json_decode($response->getContent(), true);
};

$users = array_map(
    static fn (array $user) => [
        'email' => $user['email'],
        'role' => $user['role'],
        'is_admin' => $user['is_admin'],
        'permissions' => $user['permissions'],
    ],
    $get('admin@koel.test', '/api/users'),
);
usort($users, static fn ($a, $b) => strcmp($a['email'], $b['email']));

$abilities = $get('user@koel.test', '/api/me')['abilities'];
sort($abilities);

echo json_encode(['users' => $users, 'abilities' => $abilities], JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES);
