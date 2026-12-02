<?php

/**
 * The legacy app's side of tests/it/install_helpers.rs, run inside the legacy checkout against the
 * test's database. During an HTTP request as the user, it sets the organization's `php-branding`
 * setting to each value read from stdin (a JSON array) in turn, then prints the audit rows
 * owen-it/laravel-auditing wrote for that setting and what `Setting::get` reads of the settings
 * Rust wrote.
 *
 *   php legacy.php <organization id> <user id> <url> <ip address> <user agent> < values.json
 *
 * Prints {"setting_id": ..., "audits": [{"<column>": <value>, ...}], "rust": {...}}, the audit rows
 * without `id` and the timestamps and with `ip_address` as text.
 */

use App\Models\Audit;
use App\Models\Organization;
use App\Models\Setting;
use App\Models\User;
use Illuminate\Contracts\Http\Kernel;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\Auth;
use Illuminate\Support\Facades\DB;

[, $organizationId, $userId, $url, $ip, $userAgent] = $argv;
$values = json_decode(stream_get_contents(STDIN), true);

// Audits are off in the console (`audit.console` is false), so the app must think it serves a
// request...
$_SERVER['APP_RUNNING_IN_CONSOLE'] = $_ENV['APP_RUNNING_IN_CONSOLE'] = 'false';
putenv('APP_RUNNING_IN_CONSOLE=false');

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';

$request = Request::create($url, 'POST', server: ['REMOTE_ADDR' => $ip, 'HTTP_USER_AGENT' => $userAgent]);
$app->instance('request', $request);
$app->make(Kernel::class)->bootstrap();

if ($app->runningInConsole()) {
    fwrite(STDERR, "the app still thinks it runs in the console\n");
    exit(1);
}

Auth::guard('api')->setUser(User::query()->findOrFail($userId));
$organization = Organization::query()->findOrFail($organizationId);

foreach ($values as $value) {
    Setting::set('php-branding', $value, $organization);
}

$setting = Setting::query()->where('key', 'php-branding')->firstOrFail();

$audits = DB::table('audits')
    ->select(DB::getDriverName() === 'pgsql' ? ['*', DB::raw('host(ip_address) AS ip_text')] : ['*'])
    ->where('auditable_type', Setting::class)
    ->where('auditable_id', (string) $setting->id)
    ->orderBy('id')
    ->get()
    ->map(static function ($row): array {
        $row = (array) $row;

        if (array_key_exists('ip_text', $row)) {
            $row['ip_address'] = $row['ip_text'];
            unset($row['ip_text']);
        }

        unset($row['id'], $row['created_at'], $row['updated_at']);

        return $row;
    });

echo
    json_encode([
        'setting_id' => $setting->id,
        'audits' => $audits,
        'rust' => [
            'branding' => Setting::get('rust-branding', $organization),
            'media_path' => Setting::get('rust-media-path'),
        ],
    ])
;
