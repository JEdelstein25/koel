<?php

/**
 * The PHP half of tests/it/ai_settings.rs: boots the legacy koel app on the database that DB_* in
 * the environment names and saves or reads the default organization's AI settings through
 * SettingService.
 *
 * Usage:
 *   php ai_settings.php <legacy-koel-path> set <provider> <key>   Turns the assistant on with the key.
 *   php ai_settings.php <legacy-koel-path> get                    Prints the settings as JSON, key included.
 */

use App\Models\Organization;
use App\Services\SettingService;
use Illuminate\Contracts\Console\Kernel;
use Laravel\Ai\Enums\Lab;

[, $legacy, $action] = $argv;

require $legacy . '/vendor/autoload.php';
$app = require $legacy . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

$service = app(SettingService::class);

if ($action === 'set') {
    $service->updateAiSettings(Organization::default(), true, Lab::from($argv[3]), $argv[4]);
} else {
    $settings = $service->getAiSettings(Organization::default());
    echo
        json_encode([
            'enabled' => $settings->enabled,
            'provider' => $settings->provider?->value,
            'api_key' => $settings->apiKey,
        ])
    ;
}
