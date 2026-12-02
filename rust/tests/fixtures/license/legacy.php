<?php

/**
 * The legacy app's side of tests/it/license.rs, run inside the legacy checkout against the test's
 * database.
 *
 *   php legacy.php write   Creates a license with PHP's License factory and prints its ID, key and
 *                          instance ID as {"id": .., "key": .., "instance_id": ..}.
 *   php legacy.php read    Reads {"id": ..} on stdin and prints that license as the PHP model reads
 *                          it: key, hash, instance, meta and dates.
 *   php legacy.php prime DIR
 *                          With the file cache store in DIR, adds a license the (faked) license API
 *                          rejects, resolves the status, which PHP caches as invalid, and prints
 *                          {"plus": .., "themes": <status of GET api/themes>}.
 *   php legacy.php check DIR
 *                          The same with the license API validating every license, without adding
 *                          one: what PHP serves once its cache no longer holds the status.
 */

use App\Facades\License as LicenseFacade;
use App\Http\Integrations\LemonSqueezy\Requests\ValidateLicenseRequest;
use App\Models\License;
use App\Models\User;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Contracts\Http\Kernel as HttpKernel;
use Illuminate\Http\Request;
use Saloon\Http\Faking\MockResponse;
use Saloon\Laravel\Facades\Saloon;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

echo
    json_encode(match ($argv[1]) {
        'write' => write(),
        'read' => read(json_decode(stream_get_contents(STDIN), true)),
        'prime' => status($argv[2], true),
        'check' => status($argv[2], false),
    })
;

function write(): array
{
    $license = License::factory()->create(['key' => 'php-written-license-key']);

    return ['id' => $license->id, 'key' => $license->key, 'instance_id' => $license->instance->id];
}

function read(array $keys): array
{
    $license = License::query()->findOrFail($keys['id']);

    return [
        'key' => $license->key,
        'hash' => $license->hash,
        'instance' => $license->instance->toArray(),
        'meta' => $license->meta->toArray(),
        'created_at' => $license->created_at->format('Y-m-d H:i:s'),
        'expires_at' => $license->expires_at?->format('Y-m-d H:i:s'),
        'hash_matches' => $license->hash === sha1($license->key . config('app.key')),
    ];
}

function status(string $cachePath, bool $prime): array
{
    config(['cache.default' => 'file', 'cache.stores.file.path' => $cachePath]);

    if ($prime) {
        License::factory()->create(['key' => 'a-rejected-license-key']);
        Saloon::fake([ValidateLicenseRequest::class => MockResponse::make(status: 404)]);
    } else {
        Saloon::fake([
            ValidateLicenseRequest::class => MockResponse::make(body: file_get_contents(__DIR__
            . '/../../../../tests/fixtures/lemonsqueezy/license-validated-successful.json')),
        ]);
    }

    $token = User::query()->firstOrFail()->createToken('license')->plainTextToken;
    $plus = LicenseFacade::isPlus();
    app()->forgetScopedInstances();

    $response = app(HttpKernel::class)->handle(Request::create('/api/themes', 'GET', server: [
        'HTTP_AUTHORIZATION' => "Bearer $token",
        'HTTP_ACCEPT' => 'application/json',
    ]));

    return ['plus' => $plus, 'themes' => $response->getStatusCode()];
}
