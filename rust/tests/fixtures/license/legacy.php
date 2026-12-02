<?php

/**
 * The legacy app's side of tests/it/license.rs, run inside the legacy checkout against the test's
 * database.
 *
 *   php legacy.php write   Creates a license with PHP's License factory and prints its ID, key and
 *                          instance ID as {"id": .., "key": .., "instance_id": ..}.
 *   php legacy.php read    Reads {"id": ..} on stdin and prints that license as the PHP model reads
 *                          it: key, hash, instance, meta and dates.
 */

use App\Models\License;
use Illuminate\Contracts\Console\Kernel;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

echo
    json_encode(match ($argv[1]) {
        'write' => write(),
        'read' => read(json_decode(stream_get_contents(STDIN), true)),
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
