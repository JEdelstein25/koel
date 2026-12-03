<?php

/**
 * The legacy app's server.php and public/index.php for parity runs that need configuration koel's .env cannot
 * set (verify/parity.py uses it only when one of these variables is set, and server.php otherwise):
 *
 *   ITUNES_ENDPOINT   replaces config('koel.services.itunes.endpoint'), which PHP hardcodes, so the iTunes lookup
 *                     reaches verify/fixture_servers.py. The Rust app reads the same variable.
 *   TICKETMASTER_ENDPOINT, IPINFO_ENDPOINT
 *                     the same for the artist events cases, so Ticketmaster and IPinfo requests reach parity.py's
 *                     fake_ticketmaster().
 *   LASTFM_ENDPOINT   the same for the album and artist information cases, so Last.fm requests reach parity.py's
 *                     fake_lastfm().
 *
 * The legacy worktree stays untouched: this file only adds a hook after Laravel loads its configuration.
 */

use Illuminate\Contracts\Http\Kernel;
use Illuminate\Foundation\Bootstrap\LoadConfiguration;
use Illuminate\Http\Request;

$legacy = getcwd();
$uri = urldecode(parse_url($_SERVER['REQUEST_URI'], PHP_URL_PATH));

if ($uri !== '/' && file_exists($legacy . '/public' . $uri)) {
    return false;
}

define('LARAVEL_START', microtime(true));

require $legacy . '/bootstrap/autoload.php';

$app = require_once $legacy . '/bootstrap/app.php';

$app->afterBootstrapping(LoadConfiguration::class, static function ($app): void {
    foreach (['itunes', 'ticketmaster', 'ipinfo', 'lastfm'] as $service) {
        if ($endpoint = getenv(strtoupper($service) . '_ENDPOINT')) {
            $app['config']->set("koel.services.$service.endpoint", $endpoint);
        }
    }
});

$kernel = $app->make(Kernel::class);

$response = tap($kernel->handle($request = Request::capture()))->send();

$kernel->terminate($request, $response);
