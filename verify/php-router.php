<?php

/**
 * The legacy app's server.php and public/index.php for parity runs that need configuration koel's .env cannot
 * set (verify/parity.py uses it only when one of these variables is set, and server.php otherwise):
 *
 *   ITUNES_ENDPOINT   replaces config('koel.services.itunes.endpoint'), which PHP hardcodes, so the iTunes lookup
 *                     reaches verify/fixture_servers.py. The Rust app reads the same variable.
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
    if ($endpoint = getenv('ITUNES_ENDPOINT')) {
        $app['config']->set('koel.services.itunes.endpoint', $endpoint);
    }
});

$kernel = $app->make(Kernel::class);

$response = tap($kernel->handle($request = Request::capture()))->send();

$kernel->terminate($request, $response);
