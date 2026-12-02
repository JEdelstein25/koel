<?php

/**
 * The PHP half of tests/youtube.rs: boots the legacy koel app on the database that DB_* in the
 * environment names and saves or reads the default organization's YouTube API key through
 * YouTubeService.
 *
 * Usage:
 *   php youtube_key.php <legacy-koel-path> set <key>   Saves the key.
 *   php youtube_key.php <legacy-koel-path> get         Prints the stored key, or nothing.
 */

use App\Models\Organization;
use App\Services\Integrations\YouTubeService;
use Illuminate\Contracts\Console\Kernel;

[, $legacy, $action] = $argv;

require $legacy . '/vendor/autoload.php';
$app = require $legacy . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();
config(['koel.services.youtube.key' => null]);

$service = app(YouTubeService::class);

if ($action === 'set') {
    $service->updateApiKey(Organization::default(), $argv[3]);
} else {
    echo $service->getApiKey(Organization::default());
}
