<?php

/**
 * The legacy app's side of rust/tests/it/two_factor.rs, run inside the legacy checkout against the
 * test's database.
 *
 *   php legacy.php enroll <email>             Enrolls the user with TwoFactorAuthenticator and confirms
 *                                             two-factor with new recovery codes. Prints {"secret",
 *                                             "recovery_codes"}.
 *   php legacy.php challenge <email> <code>   Starts a two-factor login for the user and sends the code
 *                                             to POST api/me/two-factor-challenge through PHP's HTTP
 *                                             kernel. Prints {"status", "signed_in", "recovery_codes"},
 *                                             with the codes the user has left.
 */

use App\Models\User;
use App\Services\Auth\AuthenticationService;
use App\Services\Auth\TwoFactorAuthenticator;
use Illuminate\Contracts\Console\Kernel as ConsoleKernel;
use Illuminate\Contracts\Http\Kernel as HttpKernel;
use Illuminate\Http\Request;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(ConsoleKernel::class)->bootstrap();

$user = User::query()->where('email', $argv[2])->firstOrFail();

echo
    json_encode(match ($argv[1]) {
        'enroll' => enroll($user),
        'challenge' => challenge($app, $user, $argv[3]),
    })
;

function enroll(User $user): array
{
    $service = app(TwoFactorAuthenticator::class);
    $service->enroll($user);
    $service->confirm($user, $service->generateRecoveryCodes());
    $user->refresh();

    return ['secret' => $user->two_factor_secret, 'recovery_codes' => $user->two_factor_recovery_codes];
}

function challenge($app, User $user, string $code): array
{
    $loginToken = app(AuthenticationService::class)->generateTwoFactorLoginToken($user);
    $response = $app->make(HttpKernel::class)->handle(Request::create(
        'api/me/two-factor-challenge',
        'POST',
        server: ['HTTP_ACCEPT' => 'application/json', 'CONTENT_TYPE' => 'application/json'],
        content: json_encode(['login_token' => $loginToken, 'code' => $code]),
    ));

    return [
        'status' => $response->getStatusCode(),
        'signed_in' => isset(json_decode($response->getContent(), true)['token']),
        'recovery_codes' => $user->refresh()->two_factor_recovery_codes,
    ];
}
