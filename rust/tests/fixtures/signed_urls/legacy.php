<?php

/**
 * PHP's signed audio and embed URLs, for tests/it/signed_urls.rs.
 *
 * Record the known answers (URLs the legacy app signs at a fixed time):
 *
 *     env -i PATH="$PATH" php tests/fixtures/signed_urls/legacy.php /home/user/workspace/koel-legacy \
 *         > tests/fixtures/signed_urls/php-urls.json
 *
 * Check URLs the way the legacy routes do: `verify` reads {"now", "key", "previous_keys", "urls":
 * [{"url", "absolute"}]} from stdin and prints one verdict per URL: `audio.auth`'s
 * hasValidRelativeSignatureWhileIgnoring(['time']), or the `signed` middleware's
 * hasValidSignature() for an absolute URL (embeds.stream).
 */

use App\Enums\NativelyPlayableLosslessFormat;
use App\Models\RadioStation;
use App\Models\Song;
use App\Models\User;
use App\Services\Streamer\AudioUrlSigner;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Http\Request;
use Illuminate\Support\Carbon;
use Illuminate\Support\Facades\URL;

$legacy = rtrim($argv[1] ?? '', '/');
$mode = $argv[2] ?? 'generate';

if (!is_file("$legacy/bootstrap/app.php")) {
    fwrite(STDERR, "Usage: php legacy.php <legacy app directory> [generate|verify]\n");
    exit(1);
}

const APP_URL = 'http://music.example.com';

const KEY = 'base64:u8YGkMzKYSb8m3KxJ2Ag8Gv5hm1cJ8QxnLZ0zVsJ0yI=';

const OLD_KEY = 'base64:1JyB7CxJvUMbBm6w7zSikWJuCMO3yTjm6c5nYSJtX1g=';

const NOW = 1_800_000_000;

foreach ([
    'APP_URL' => APP_URL,
    'APP_KEY' => KEY,
    'LOG_CHANNEL' => 'null',
    'CACHE_STORE' => 'array',
] as $name => $value) {
    putenv("$name=$value");
    $_ENV[$name] = $value;
    $_SERVER[$name] = $value;
}

require "$legacy/vendor/autoload.php";

set_exception_handler(static function (Throwable $e): never {
    fwrite(STDERR, (string) $e);
    exit(1);
});

$app = require "$legacy/bootstrap/app.php";
$app->make(Kernel::class)->bootstrap();

if ($mode === 'verify') {
    $input = json_decode(stream_get_contents(STDIN), true, flags: JSON_THROW_ON_ERROR);
    Carbon::setTestNow(Carbon::createFromTimestamp($input['now']));
    config(['app.key' => $input['key'], 'app.previous_keys' => $input['previous_keys']]);

    $verdicts = array_map(
        static function (array $case): bool {
            $request = Request::create($case['url']);
            // Request::create() rebuilds the query string; keep the URL's own, as a server would...
            $request->server->set('QUERY_STRING', (string) parse_url($case['url'], PHP_URL_QUERY));

            return (
                $case['absolute']
                    ? URL::hasValidSignature($request)
                    : $request->hasValidRelativeSignatureWhileIgnoring(['time'])
            );
        },
        $input['urls'],
    );

    echo json_encode($verdicts), "\n";
    exit(0);
}

Carbon::setTestNow(Carbon::createFromTimestamp(NOW));
$signer = app(AudioUrlSigner::class);

$song = static fn (string $id, float $length): Song => (new Song())->forceFill(['id' => $id, 'length' => $length]);
$user = static fn (string $publicId): User => (new User())->forceFill(['public_id' => $publicId]);
$station = static fn (string $id): RadioStation => (new RadioStation())->forceFill(['id' => $id]);

$songId = '6a1b6bd2-4b5e-4f0c-9bb1-3e8c4c2f6d10';
$publicId = 'b2f7c8a4-0f1e-4d3c-8a9b-7c6d5e4f3a21';
$odd = 'id with spaces+plus/slash=eq&amp;é%25~*';

$cases = [];
$record = static function (string $name, array $input, string $url) use (&$cases): void {
    $cases[] = ['name' => $name, 'input' => $input, 'url' => $url];
};

foreach ([
    ['plain', 'cdn' => null, 'length' => 245.3, 'transcode' => false, 'lossless' => []],
    ['whole length', 'cdn' => null, 'length' => 3600.0, 'transcode' => false, 'lossless' => []],
    ['transcode', 'cdn' => null, 'length' => 245.3, 'transcode' => true, 'lossless' => ['flac']],
    ['lossless', 'cdn' => null, 'length' => 0.2, 'transcode' => false, 'lossless' => ['flac', 'alac']],
    ['cdn', 'cdn' => 'https://cdn.example.com/', 'length' => 10, 'transcode' => false, 'lossless' => ['wav', 'aiff']],
] as $case) {
    config(['koel.cdn.url' => $case['cdn']]);
    $formats = array_map(NativelyPlayableLosslessFormat::from(...), $case['lossless']);
    $record(
        "song.play/{$case[0]}",
        [
            'song' => $songId,
            'length' => $case['length'],
            'user' => $publicId,
            'transcode' => $case['transcode'],
            'lossless' => $case['lossless'],
            'cdn' => $case['cdn'],
        ],
        $signer->signSongPlayUrl($song($songId, $case['length']), $user($publicId), $case['transcode'], $formats),
    );
}

config(['koel.cdn.url' => null]);
$record(
    'song.play/odd ids',
    ['song' => $odd, 'length' => 1.0, 'user' => $odd, 'transcode' => false, 'lossless' => [], 'cdn' => null],
    $signer->signSongPlayUrl($song($odd, 1.0), $user($odd), false),
);

$stationId = '01JDXK8Q3V7N2M5P9R4T6W8Y0Z';
$record(
    'radio.stream',
    ['station' => $stationId, 'user' => $publicId, 'cdn' => null],
    $signer->signRadioStreamUrl($station($stationId), $user($publicId)),
);
config(['koel.cdn.url' => 'https://cdn.example.com']);
$record(
    'radio.stream/cdn',
    ['station' => $stationId, 'user' => $publicId, 'cdn' => 'https://cdn.example.com'],
    $signer->signRadioStreamUrl($station($stationId), $user($publicId)),
);
$record(
    'songs.download/cdn ignored',
    ['song' => $songId, 'user' => $publicId, 'cdn' => 'https://cdn.example.com'],
    $signer->signSongDownloadUrl($song($songId, 1.0), $user($publicId)),
);
config(['koel.cdn.url' => null]);
$record(
    'songs.download',
    ['song' => $songId, 'user' => $publicId, 'cdn' => null],
    $signer->signSongDownloadUrl($song($songId, 1.0), $user($publicId)),
);

$embedId = '01JDXM2B4C6D8E0F1G3H5J7K9M';
// An encrypted EmbedOptions payload has +, / and = in it...
$options = 'eyJpdiI6IkZ+L3o9PSIsInZhbHVlIjoiYS9iK2M9In0=';
foreach (['embeds.stream' => $options, 'embeds.stream/odd options' => $odd] as $name => $value) {
    $record($name, ['embed' => $embedId, 'song' => $songId, 'options' => $value], URL::temporarySignedRoute(
        'embeds.stream',
        now()->addDay(),
        [
            'song' => $songId,
            'embed' => $embedId,
            'options' => $value,
        ],
    ));
}

config(['app.key' => OLD_KEY]);
$record(
    'song.play/previous key',
    ['song' => $songId, 'length' => 245.3, 'user' => $publicId, 'transcode' => false, 'lossless' => [], 'cdn' => null],
    $signer->signSongPlayUrl($song($songId, 245.3), $user($publicId), false),
);

echo
    json_encode(
        [
            'app_url' => APP_URL,
            'key' => KEY,
            'old_key' => OLD_KEY,
            'now' => NOW,
            'cases' => $cases,
        ],
        JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE,
    ),
    "\n"
;
