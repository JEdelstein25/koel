<?php

/**
 * The PHP half of tests/images.rs's encoding parity check: boots the legacy koel app and encodes
 * each source with its ImageWriter, as ImageStorage::storeImage() does.
 *
 * Usage:
 *   php images.php <legacy-koel-path> '[{"source": <path>, "maxWidth": <int>, "blur": <int|null>, "out": <path>}, ...]'
 *     Writes each encoded image to its `out` and prints the writer's format, such as `avif`.
 */

use App\Services\Image\ImageWriter;
use App\Values\ImageWritingConfig;
use Illuminate\Contracts\Console\Kernel;

[, $legacy, $jobs] = $argv;

require $legacy . '/vendor/autoload.php';
$app = require $legacy . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

$writer = app(ImageWriter::class);

foreach (json_decode($jobs, true, flags: JSON_THROW_ON_ERROR) as $job) {
    $writer->write(
        $job['out'],
        $job['source'],
        ImageWritingConfig::make(maxWidth: $job['maxWidth'], blur: $job['blur']),
    );
}

echo $writer->format(), PHP_EOL;
