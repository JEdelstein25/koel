<?php

/**
 * The legacy app's side of rust/tests/it/password_reset.rs, run inside the legacy checkout against
 * the test's database.
 *
 *   php legacy.php issue EMAIL   Creates a reset token for the user with PHP's password broker and
 *                                prints it as JSON.
 *   php legacy.php reset         Reads {"email", "password", "token"} on stdin, resets with
 *                                AuthenticationService::tryResetPasswordUsingBroker and prints
 *                                {"reset", "password_matches", "resets_left"}.
 */

use App\Models\User;
use App\Services\Auth\AuthenticationService;
use Illuminate\Contracts\Console\Kernel as ConsoleKernel;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Hash;
use Illuminate\Support\Facades\Password;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(ConsoleKernel::class)->bootstrap();

echo
    json_encode(match ($argv[1]) {
        'issue' => Password::createToken(User::query()->where('email', $argv[2])->firstOrFail()),
        'reset' => reset_password(json_decode(stream_get_contents(STDIN), true)),
    })
;

function reset_password(array $input): array
{
    $reset = app(AuthenticationService::class)->tryResetPasswordUsingBroker(
        $input['email'],
        $input['password'],
        $input['token'],
    );
    $user = User::query()->where('email', $input['email'])->firstOrFail();

    return [
        'reset' => $reset,
        'password_matches' => Hash::check($input['password'], $user->password),
        'resets_left' => DB::table('password_resets')->where('email', $input['email'])->count(),
    ];
}
