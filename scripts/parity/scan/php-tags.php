<?php

/**
 * Tags-only side of the scan parity check (scripts/parity/scan/run.py --tags-only).
 *
 * Runs FileScanner::scan() of the frozen legacy app (KOEL_LEGACY_DIR) on every path given and prints one JSON
 * array: per file, `path` plus either `error` (the UnreadableMediaFileException message) or `info`, which is
 * ScanInformation::toArray() without `hash`, and with `cover` reduced to its MIME type and decoded size.
 *
 *   php scripts/parity/scan/php-tags.php FILE...
 */

use App\Services\Scanners\FileScanner;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Arr;

$legacy = getenv('KOEL_LEGACY_DIR') ?: dirname(__DIR__, 4) . '/koel-legacy';

require $legacy . '/vendor/autoload.php';
$app = require $legacy . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

$scanner = app(FileScanner::class);
$out = [];

foreach (array_slice($argv, 1) as $path) {
    try {
        $info = $scanner->scan($path)->toArray();
    } catch (Throwable $e) {
        $out[] = ['path' => $path, 'error' => $e->getMessage()];
        continue;
    }

    unset($info['hash']);
    $data = Arr::get($info, 'cover.data');
    $size = $data ? getimagesizefromstring($data) : false;
    $info['cover'] = $data
        ? [
            'mime' => Arr::get($info, 'cover.image_mime'),
            'width' => $size ? $size[0] : null,
            'height' => $size ? $size[1] : null,
        ] : null;
    $out[] = ['path' => $path, 'info' => $info];
}

echo
    json_encode(
        $out,
        JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_INVALID_UTF8_SUBSTITUTE,
    ) . PHP_EOL
;
