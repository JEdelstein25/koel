<?php

/**
 * Records what the PHP helpers return, for tests/helpers_php_parity.rs.
 *
 *     env -i PATH="$PATH" php tests/fixtures/helpers/generate.php /home/user/workspace/koel-legacy \
 *         > tests/fixtures/helpers/php-values.json
 *
 * Each environment case boots a fresh legacy app with only that case's variables (no .env file),
 * the way the Rust test builds its app. Paths under the legacy base path start with `{base}`.
 * Byte strings are hex.
 */

use App\Helpers\Encoding\Bom;
use App\Helpers\Encoding\TagFixer;
use App\Helpers\LuceneQuery;
use App\Helpers\MbidReader;
use App\Helpers\QueryStringParser;
use App\Helpers\SortTitle;
use App\Helpers\SyncedLyricsConverter;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Facades\Facade;

$legacy = rtrim($argv[1] ?? '', '/');

if (!is_file("$legacy/bootstrap/app.php")) {
    fwrite(STDERR, "Usage: php generate.php <legacy app directory>\n");
    exit(1);
}

require "$legacy/vendor/autoload.php";

set_exception_handler(static function (Throwable $e): never {
    fwrite(STDERR, (string) $e);
    exit(1);
});

const APP_URL = 'http://music.example.com';

// is_image() reports the notices it rescues; keep them out of the legacy app's log.
putenv('LOG_CHANNEL=null');
$_ENV['LOG_CHANNEL'] = 'null';
$_SERVER['LOG_CHANNEL'] = 'null';

$envCases = [
    [
        'env' => ['APP_URL' => APP_URL],
        'calls' => [
            ['static_url', [null]],
            ['static_url', ['']],
            ['static_url', ['img/a.png']],
            ['static_url', ['/img/a.png']],
            ['static_url', ['  x.js  ']],
            ['static_url', ['https://other.example.com/x.png']],
            ['static_url', ['ftp://files.example.com/x.png']],
            ['static_url', ['c:/x.png']],
            ['base_url', []],
            ['app_url', ['']],
            ['app_url', ['/#/reset-password/payload']],
            ['app_url', ['albums/1']],
            ['app_url', ['//double']],
            ['client_url', ['/albums/123']],
            ['client_url', ['']],
            ['image_storage_path', [null]],
            ['image_storage_path', ['']],
            ['image_storage_path', ['0']],
            ['image_storage_path', ['cover.webp']],
            ['image_storage_path', ['/cover.webp']],
            ['image_storage_url', [null]],
            ['image_storage_url', ['']],
            ['image_storage_url', ['cover.webp']],
            ['image_storage_url', ['/cover.webp']],
            ['koel_user_agent', []],
            ['gravatar', ['koel@example.com', 192]],
            ['gravatar', ['  KOEL@Example.com  ', 64]],
            ['avatar_or_gravatar', [null, 'koel@example.com']],
            ['avatar_or_gravatar', ['', 'koel@example.com']],
            ['avatar_or_gravatar', ['https://example.com/me.png', 'koel@example.com']],
            ['avatar_or_gravatar', ['http://example.com/me.png', 'koel@example.com']],
            ['avatar_or_gravatar', ['me.webp', 'koel@example.com']],
        ],
    ],
    [
        'env' => ['APP_URL' => 'https://music.example.com/koel/', 'CLEAN_URLS_ENABLED' => 'true'],
        'calls' => [
            ['static_url', ['img/a.png']],
            ['base_url', []],
            ['app_url', ['/x']],
            ['client_url', ['/albums/123']],
            ['client_url', ['albums/123']],
            ['client_url', ['']],
        ],
    ],
    [
        'env' => ['APP_URL' => APP_URL, 'CDN_URL' => ' https://cdn.example.com/ '],
        'calls' => [
            ['static_url', [null]],
            ['static_url', ['img/a.png']],
            ['static_url', ['//img/a.png ']],
            ['static_url', ['https://other.example.com/x.png']],
            ['image_storage_url', ['cover.webp']],
            ['avatar_or_gravatar', ['me.webp', 'koel@example.com']],
        ],
    ],
    [
        'env' => ['APP_URL' => APP_URL, 'ASSET_URL' => 'https://assets.example.com//'],
        'calls' => [
            ['static_url', [null]],
            ['static_url', ['img/a.png']],
            ['base_url', []],
            ['image_storage_url', ['cover.webp']],
        ],
    ],
    [
        'env' => ['APP_URL' => APP_URL, 'IMAGE_STORAGE_DIR' => '/srv/images/'],
        'calls' => [
            ['image_storage_path', ['cover.webp']],
            ['image_storage_url', ['cover.webp']],
        ],
    ],
    [
        'env' => ['APP_URL' => APP_URL, 'IMAGE_STORAGE_URL' => 'https://img.example.com/'],
        'calls' => [
            ['image_storage_url', ['cover.webp']],
            ['image_storage_url', ['/cover.webp']],
            ['avatar_or_gravatar', ['me.webp', 'koel@example.com']],
        ],
    ],
    [
        'env' => [
            'APP_URL' => APP_URL,
            'IMAGE_STORAGE_DRIVER' => 's3',
            'IMAGE_STORAGE_DIR' => '/artwork/',
            'IMAGE_STORAGE_URL' => 'https://img.example.com',
            'AWS_ACCESS_KEY_ID' => 'dummy-key',
            'AWS_SECRET_ACCESS_KEY' => 'dummy-secret',
            'AWS_BUCKET' => 'dummy-bucket',
        ],
        'calls' => [
            ['image_storage_url', ['cover.webp']],
            ['image_storage_url', ['/cover.webp']],
        ],
    ],
    [
        'env' => [
            'APP_URL' => APP_URL,
            'IMAGE_STORAGE_DRIVER' => 's3',
            'IMAGE_STORAGE_URL' => 'https://img.example.com/',
            'AWS_ACCESS_KEY_ID' => 'dummy-key',
            'AWS_SECRET_ACCESS_KEY' => 'dummy-secret',
            'AWS_BUCKET' => 'dummy-bucket',
        ],
        'calls' => [
            ['image_storage_url', ['cover.webp']],
        ],
    ],
    [
        'env' => ['APP_URL' => APP_URL, 'ARTIFACTS_PATH' => '/var/koel/artifacts'],
        'calls' => [
            ['artifact_path', [null]],
            ['artifact_path', ['']],
            ['artifact_path', ['transcodes/a.mp3']],
            ['artifact_path', ['/transcodes/']],
        ],
    ],
    [
        'env' => ['APP_URL' => APP_URL, 'ARTIFACTS_PATH' => '/var/koel/artifacts/'],
        'calls' => [
            ['artifact_path', ['transcodes/a.mp3']],
        ],
    ],
    [
        'env' => [
            'APP_URL' => APP_URL,
            'GRAVATAR_URL' => 'https://gravatar.example.com/avatar',
            'GRAVATAR_DEFAULT' => 'https://example.com/avatar a*b~c.png',
        ],
        'calls' => [
            ['gravatar', ['koel@example.com', 64]],
            ['avatar_or_gravatar', [null, 'koel@example.com']],
        ],
    ],
    // The Rust test app falls back to the log mailer without a .env file, so name smtp.
    ['env' => ['APP_URL' => APP_URL, 'MAIL_MAILER' => 'smtp'], 'calls' => [['mailer_configured', []]]],
    ['env' => ['APP_URL' => APP_URL, 'MAIL_MAILER' => 'log'], 'calls' => [['mailer_configured', []]]],
    ['env' => ['APP_URL' => APP_URL, 'MAIL_MAILER' => 'array'], 'calls' => [['mailer_configured', []]]],
];

$hex = static fn (string $value): string => bin2hex($value);
$unhex = static fn (string $value): string => hex2bin($value);

$pureCases = [
    'simple_hash' => [[null], [''], ['koel'], ['安妮']],
    'cache_key' => [
        [['latest version number']],
        [['artist mbid', 'Sigur Rós']],
        [['two-factor login token', 42]],
        [[
            'a',
            null,
            'b',
        ]],
    ],
    'lucene_phrase' => [
        ['Radiohead'],
        ['Pink Floyd'],
        ['Say "Yes"'],
        ['AC\\DC'],
        ['Sigur Rós AND Björk'],
        [''],
        ['\\"'],
    ],
    'sort_title_from_title' => [
        ['The Song'],
        ['A Song'],
        ['An Ocean'],
        ['Los Lobos'],
        ['Les Misérables'],
        ['the clock ticks on'],
        ['Theory of Everything'],
        ['A-ha'],
        ['The'],
        ['  The Song  '],
        ["\u{2060}The Puppet\u{200B} King"],
        ['THE ÉCOLE'],
        ['la ßtraße'],
        ["The\tTab"],
        ["The\u{3000}Ideographic"],
        ["\u{3164}\u{00A0}Le Café\u{2800}"],
        ["The\nNewline"],
        ["El\u{FEFF} Niño"],
        [str_repeat('ê', 300)],
        ['The ' . str_repeat('a', 200)],
    ],
    'sort_title_clean' => [
        ['  Song, The '],
        ["\u{200E}x\u{200F}"],
        [str_repeat('漢', 250)],
        ["\0 padded \0"],
    ],
    'query_string_parse' => [
        ['songId=a&songId=b&songId=c'],
        ['name=Mix'],
        ['my%20key=hello%20world'],
        ['plain=x&things%5B%5D=a&things%5B%5D=b'],
        ['flag&ok=1'],
        [''],
        ['a+b=c+d&e=%zz&f=%4&g=%41%42&h=='],
        ['x[]=1&y=2&=empty&z='],
        ['n=%E5%AE%89&n=%C3%A9'],
    ],
    'html_entity_decode' => [
        ['Tom &amp; Jerry'],
        ['&lt;b&gt; &quot;x&quot; &#039;y&#39; &apos;z&apos;'],
        ['&eacute;&Eacute;&euro;&hearts;&nbsp;|'],
        ['&#233;&#xE9;&#XE9;&#x1F600;'],
        ['&amp;lt; &unknown; &amp &#; &#x; &#65 &#65;'],
        [
            '&#0; &#1; &#9;&#10;&#13; &#127; &#128; &#160; &#xD800; &#xFFFE; &#xFDD0; &#x10FFFF; &#x110000; &#99999999999999999999;',
        ],
        ['&AMP; &Amp; &lt3; &&amp;'],
        ['trailing &'],
    ],
    'mbid' => [
        [
            [],
            [
                'musicbrainz_trackid' => ['11111111-1111-1111-1111-111111111111'],
                'musicbrainz_albumid' => ['22222222-2222-2222-2222-222222222222'],
                'musicbrainz_artistid' => ['33333333-3333-3333-3333-333333333333'],
                'musicbrainz_albumartistid' => ['44444444-4444-4444-4444-444444444444'],
            ],
        ],
        [
            [],
            [
                'text' => [
                    'MusicBrainz Album Id' => '66666666-6666-6666-6666-666666666666',
                    'MusicBrainz Artist Id' => '77777777-7777-7777-7777-777777777777',
                    'MusicBrainz Album Artist Id' => '88888888-8888-8888-8888-888888888888',
                    'MusicBrainz Release Track Id' => '55555555-5555-5555-5555-555555555555',
                ],
            ],
        ],
        [
            [
                'id3v2' => [
                    'UFID' => [
                        ['ownerid' => 'http://www.cddb.com/id3/taginfo1.html', 'data' => 'not-an-mbid'],
                        ['ownerid' => 'http://musicbrainz.org', 'data' => '99999999-9999-9999-9999-999999999999'],
                    ],
                ],
            ],
            ['musicbrainz_albumid' => [''], 'text' => ['MusicBrainz Album Id' => 'from-txxx']],
        ],
        [
            ['id3v2' => ['UFID' => [['ownerid' => 'http://musicbrainz.org', 'data' => '']]]],
            [
                'musicbrainz_trackid' => ['0'],
                'musicbrainz_artistid' => ['0'],
                'text' => ['MusicBrainz Artist Id' => '0'],
            ],
        ],
        [[], []],
    ],
    'sylt' => [
        [[[
            'timestampformat' => 2,
            'lyrics' => [
                ['data' => 'First line', 'timestamp' => 12_340],
                ['data' => 'Second line', 'timestamp' => 65_060],
            ],
        ]]],
        [[[
            'timestampformat' => 2,
            'lyrics' => [['data' => 'Intro line'], ['data' => 'Next line', 'timestamp' => 5000]],
        ]]],
        [[[
            'timestampformat' => 2,
            'lyrics' => [
                ['data' => 'Intro', 'timestamp' => 1000],
                ['data' => 'Malformed line'],
                ['data' => 'Outro', 'timestamp' => 2000],
            ],
        ]]],
        [[
            ['timestampformat' => 1, 'lyrics' => [['data' => 'Frame timestamps', 'timestamp' => 1]]],
            ['timestampformat' => 2, 'lyrics' => [['data' => 'Real line', 'timestamp' => 3000]]],
        ]],
        [[['timestampformat' => 1, 'lyrics' => [['data' => 'Frame timestamps', 'timestamp' => 1]]]]],
        [[]],
        [[
            'not a frame',
            [
                'timestampformat' => '2',
                'lyrics' => [
                    'not an entry',
                    ['data' => '  Tom &amp; Jerry &#039;s  ', 'timestamp' => '3725999'],
                    ['data' => '   ', 'timestamp' => 4000],
                    ['data' => '°²ÄÝ°²ÄÝ', 'timestamp' => -50],
                    ['data' => 42, 'timestamp' => 6_000_000],
                    ['data' => 'Null timestamp', 'timestamp' => null],
                ],
            ],
        ]],
        [[['timestampformat' => 2, 'lyrics' => [['data' => '', 'timestamp' => 1], ['data' => '   ']]]]],
        [[['timestampformat' => 2, 'lyrics' => 'not a list']]],
    ],
    'bom_strip' => array_map(static fn (string $bytes): array => [$hex($bytes)], [
        '',
        'Beethoven',
        "\xEF\xBB\xBFBeethoven",
        "\xFE\xFF" . mb_convert_encoding('Beethoven ♪ 𝄞', 'UTF-16BE', 'UTF-8'),
        "\xFF\xFE" . mb_convert_encoding('Beethoven ♪ 𝄞', 'UTF-16LE', 'UTF-8'),
        "\x00\x00\xFE\xFF" . mb_convert_encoding('Beethoven ♪ 𝄞', 'UTF-32BE', 'UTF-8'),
        "\xFF\xFE\x00\x00" . mb_convert_encoding('Beethoven ♪ 𝄞', 'UTF-32LE', 'UTF-8'),
        "\xFE\xFF\x00A\xD8\x00\x00B\xDC\x00\x00C\x00",
        "\xFF\xFEA\x00\x00\xD8",
        "\x00\x00\xFE\xFF\x00\x00\xD8\x00\x00\x11\x00\x00\x00\x00\x00A\x00\x00",
        "\xEF\xBB",
        "\xFF\xFE",
    ]),
    'tag_fixer_fix' => array_map(static fn (string $bytes): array => [$hex($bytes)], [
        '',
        'Café',
        '東京',
        'Привет',
        'Cafés',
        'Renée Smith',
        mb_convert_encoding('你好世界', 'GB18030', 'UTF-8'),
        mb_convert_encoding(mb_convert_encoding('安妮', 'GB18030', 'UTF-8'), 'UTF-8', 'ISO-8859-1'),
        mb_convert_encoding('Café déjà vu', 'Windows-1252', 'UTF-8'),
        "\x80\x81\x8D\x8F\x90\x9D\xFF",
        "\x80\x80\xA1\xA1",
        "\xA3\xA0\xA6\xD9 \xFE\x90",
        mb_convert_encoding("\xA3\xA0\xA6\xD9 \xFE\x90", 'UTF-8', 'ISO-8859-1'),
        "\xB0\xB2\xC4",
        "AB\xB0\xB2CD\xC4\xDD",
        "\x81\x30\x81\x30\xB0\xB2",
        mb_convert_encoding('°²ÄÝ ü', 'UTF-8', 'UTF-8'),
    ]),
];

$pureCases['is_image'] = array_map(static fn (string $bytes): array => [$hex($bytes)], [
    '',
    'GI',
    'GIF89a',
    "\xFF\xD8\xFF\xE0",
    "\x89PNG\r\n\x1a\n" . str_repeat("\0", 8),
    "\x89PNG\r\n\x1a\0",
    'BM' . str_repeat("\0", 10),
    'RIFF' . "\0\0\0\0" . 'WEBPVP8 ',
    'RIFF' . "\0\0\0\0" . 'WAVEfmt ',
    "II*\0" . str_repeat("\0", 8),
    "MM\0*" . str_repeat("\0", 8),
    "\0\0\1\0" . str_repeat("\0", 8),
    "\0\0\0\x0CjP  \r\n\x87\n" . str_repeat("\0", 8),
    "\0\0\0\x1CftypavifmiflftypmiaMA1B" . str_repeat("\0", 8),
    "\0\0\0\x18ftypmif1\0\0\0\0mif1avif" . str_repeat("\0", 8),
    "\0\0\0\x18ftypheic\0\0\0\0mif1heic" . str_repeat("\0", 8),
    "\0\0\0\x18ftypisom\0\0\0\0isomiso2" . str_repeat("\0", 8),
    "\0\0\x10\x10\xFF\xFF",
    "\0\x80\x00\x81\x00\x05",
    "\0\0\0\0\0",
    "\0\0\x90\x01\x05",
    "#define test_width 8\n#define test_height 2\nstatic char test_bits[] = { 0x00 };\n",
    "#define test_width 8\n#define test_depth 2\nstatic char test_bits[] = { 0x00 };\n",
    "#define  w_width   -3x\n#defineh_height 7\n",
    "FORM\0\0\0\0ILBM",
    'FWS',
    'CWS',
    '8BPS',
    "\xFF\x4F\xFF\x51",
    "ID3\x04\0\0\0\0\0\0",
    'Just some plain text, long enough.',
]);

$results = ['env_cases' => [], 'pure' => []];

foreach ($envCases as $case) {
    foreach ($case['env'] as $key => $value) {
        putenv("$key=$value");
        $_ENV[$key] = $value;
        $_SERVER[$key] = $value;
    }

    Facade::clearResolvedInstances();
    $app = require "$legacy/bootstrap/app.php";
    $app->loadEnvironmentFrom('.env.helpers-fixture-has-no-such-file');
    $app->make(Kernel::class)->bootstrap();

    // A local images disk creates its root when it's built, and the legacy worktree's
    // public/storage may not exist. The root doesn't affect the URLs recorded here.
    if (config('filesystems.disks.images.driver') === 'local') {
        config(['filesystems.disks.images.root' => sys_get_temp_dir() . '/koel-helper-fixture-images']);
    }

    $base = $app->basePath();
    $calls = [];

    foreach ($case['calls'] as [$function, $args]) {
        $output = match ($function) {
            'image_storage_path' => image_storage_path($args[0], null, false),
            'artifact_path' => artifact_path($args[0], false),
            default => $function(...$args),
        };

        if (is_string($output) && str_starts_with($output, $base)) {
            $output = '{base}' . substr($output, strlen($base));
        }

        $calls[] = ['fn' => $function, 'args' => $args, 'out' => $output];
    }

    $results['env_cases'][] = ['env' => $case['env'], 'calls' => $calls];

    foreach (array_keys($case['env']) as $key) {
        putenv($key);
        unset($_ENV[$key], $_SERVER[$key]);
    }
}

foreach ($pureCases as $function => $cases) {
    foreach ($cases as $args) {
        $output = match ($function) {
            'simple_hash' => simple_hash($args[0]),
            'cache_key' => cache_key(...$args[0]),
            'lucene_phrase' => LuceneQuery::phrase($args[0]),
            'sort_title_from_title' => SortTitle::fromTitle($args[0]),
            'sort_title_clean' => SortTitle::clean($args[0]),
            'query_string_parse' => (object) QueryStringParser::parse($args[0]),
            'html_entity_decode' => html_entity_decode($args[0]),
            'mbid' => [
                'recording' => MbidReader::getRecordingMbid($args[0], $args[1]),
                'album' => MbidReader::getAlbumMbid($args[1]),
                'artist' => MbidReader::getArtistMbid($args[1]),
                'album_artist' => MbidReader::getAlbumArtistMbid($args[1]),
            ],
            'sylt' => SyncedLyricsConverter::fromSyltFrames($args[0]),
            'bom_strip' => $hex(Bom::strip($unhex($args[0]))),
            'tag_fixer_fix' => $hex(TagFixer::fix($unhex($args[0]))),
            'is_image' => (static function () use ($args, $unhex): bool {
                $path = tempnam(sys_get_temp_dir(), 'koel-is-image-');
                file_put_contents($path, $unhex($args[0]));
                $isImage = is_image($path);
                unlink($path);

                return $isImage;
            })(),
        };

        $results['pure'][] = ['fn' => $function, 'args' => $args, 'out' => $output];
    }
}

$results['pure'][] = [
    'fn' => 'collect_accepted_audio_extensions',
    'args' => [],
    'out' => collect_accepted_audio_extensions(),
];

echo
    json_encode($results, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_THROW_ON_ERROR),
    "\n"
;
