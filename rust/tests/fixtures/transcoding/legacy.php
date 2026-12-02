<?php

/**
 * The legacy app's side of tests/it/transcoding.rs, run inside the legacy checkout against the
 * test's database.
 *
 *   php legacy.php <song id> <bit rate>   Prints the location PHP's LocalTranscodingStrategy gives
 *                                         the song's transcode. Its Transcoder fails, so PHP must
 *                                         reuse the transcode it finds.
 *   php legacy.php <song id> preview      The same for the song's preview, which PHP's embed stream
 *                                         (PreviewStreamerAdapter) serves.
 */

use App\Models\Song;
use App\Services\Transcoding\LocalTranscodingStrategy;
use App\Services\Transcoding\Transcoder;
use App\Values\Transcoding\PreviewSection;
use Illuminate\Contracts\Console\Kernel;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

[, $songId, $bitRate] = $argv;

app()->instance(Transcoder::class, new class extends Transcoder {
    public function transcode(
        string $source,
        string $destination,
        int $bitRate,
        ?PreviewSection $previewSection = null,
    ): void {
        throw new RuntimeException('PHP transcoded again.');
    }
});

$song = Song::query()->findOrFail($songId);
$strategy = app(LocalTranscodingStrategy::class);

if ($bitRate === 'preview') {
    echo $strategy->getPreviewLocation($song);
} else {
    echo $strategy->getTranscodeLocation($song, (int) $bitRate);
}
