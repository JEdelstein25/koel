<?php

/**
 * The legacy app's side of tests/audits.rs, run inside the legacy checkout against the test's
 * database. It renames an album during an HTTP request, as the admin, and prints the audit row
 * owen-it/laravel-auditing wrote for it.
 *
 *   php legacy.php <album id> <new name> <user id> <url> <ip address> <user agent>
 *
 * Prints the row as {"<column>": <value>, ...}, without `id` and the timestamps, with
 * `ip_address` as text.
 */

use App\Models\Album;
use App\Models\Audit;
use App\Models\User;
use Illuminate\Contracts\Http\Kernel;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\Auth;
use Illuminate\Support\Facades\DB;

[, $albumId, $name, $userId, $url, $ip, $userAgent] = $argv;

// Audits are off in the console (`audit.console` is false), so the app must think it serves a
// request...
$_SERVER['APP_RUNNING_IN_CONSOLE'] = $_ENV['APP_RUNNING_IN_CONSOLE'] = 'false';
putenv('APP_RUNNING_IN_CONSOLE=false');

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';

$request = Request::create($url, 'PATCH', server: ['REMOTE_ADDR' => $ip, 'HTTP_USER_AGENT' => $userAgent]);
$app->instance('request', $request);
$app->make(Kernel::class)->bootstrap();

if ($app->runningInConsole()) {
    fwrite(STDERR, "the app still thinks it runs in the console\n");
    exit(1);
}

Auth::guard('api')->setUser(User::query()->findOrFail($userId));

$album = Album::query()->findOrFail($albumId);
$album->name = $name;
$album->save();

$audit = Audit::query()->latest('id')->firstOrFail();
$row = (array) DB::table('audits')
    ->select(DB::getDriverName() === 'pgsql' ? ['*', DB::raw('host(ip_address) AS ip_text')] : ['*'])
    ->where('id', $audit->id)
    ->first();

if (isset($row['ip_text'])) {
    $row['ip_address'] = $row['ip_text'];
    unset($row['ip_text']);
}
unset($row['id'], $row['created_at'], $row['updated_at']);

echo json_encode($row);
