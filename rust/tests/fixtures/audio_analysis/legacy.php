<?php

/**
 * The legacy app's side of tests/it/audio_analysis.rs, run inside the legacy checkout against the
 * test's database.
 *
 *   php legacy.php <song id> <file>   Analyzes <file> for the song with PHP's AudioAnalyzer and
 *                                     prints the song_analyses row as stored.
 */

use App\Models\Song;
use App\Services\AudioAnalysis\AudioAnalyzer;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Facades\DB;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

[, $songId, $file] = $argv;

app(AudioAnalyzer::class)->analyzeSong(Song::query()->findOrFail($songId), $file);

$row = DB::table('song_analyses')->where('song_id', $songId)->first();

echo json_encode([
    'loudness' => (float) $row->loudness,
    'true_peak' => (float) $row->true_peak,
    'waveform' => $row->waveform,
], JSON_PRESERVE_ZERO_FRACTION);
