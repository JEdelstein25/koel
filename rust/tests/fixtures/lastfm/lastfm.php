<?php

/**
 * The PHP side of rust/tests/lastfm.rs: known answers from the legacy app for the parts of the
 * Last.fm client that are plain functions.
 *
 *   php lastfm.php <legacy-koel-path>   prints {"signatures", "lastfm_text", "sanitized",
 *       "authorization_url"}. Its output is php-answers.json.
 *
 * - signatures: LastfmAuthenticator::createSignature() for fixed parameter sets and secrets.
 * - lastfm_text: what ArtistInformation's bio holds for a Last.fm text (FormatsLastFmText, then
 *   RichTextSanitizer in the value's constructor).
 * - sanitized: RichTextSanitizer::sanitize() (HTMLPurifier), or null when nothing readable is left.
 * - authorization_url: the URL LastfmService::getAuthorizationUrl() builds for a fixed key and
 *   callback.
 * - requests: the method, URI and body each Last.fm request sends through LastfmConnector (key
 *   "key", secret "secret"), signed, for a fixed song and a user whose session key is "my_key".
 */

use App\Http\Integrations\Lastfm\Auth\LastfmAuthenticator;
use App\Http\Integrations\Lastfm\LastfmConnector;
use App\Http\Integrations\Lastfm\Requests\GetAlbumInfoRequest;
use App\Http\Integrations\Lastfm\Requests\GetArtistInfoRequest;
use App\Http\Integrations\Lastfm\Requests\GetSessionKeyRequest;
use App\Http\Integrations\Lastfm\Requests\ScrobbleRequest;
use App\Http\Integrations\Lastfm\Requests\ToggleLoveTrackRequest;
use App\Http\Integrations\Lastfm\Requests\UpdateNowPlayingRequest;
use App\Models\Album;
use App\Models\Artist;
use App\Models\Song;
use App\Models\User;
use App\Services\RichTextSanitizer;
use App\Values\Artist\ArtistInformation;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Uri;
use Saloon\Http\Faking\MockClient;
use Saloon\Http\Faking\MockResponse;
use Saloon\Http\Request;

[, $legacy] = $argv;

require $legacy . '/vendor/autoload.php';
$app = require $legacy . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

set_exception_handler(static function (Throwable $e): never {
    fwrite(STDERR, (string) $e . PHP_EOL);
    exit(1);
});

$signatureCases = [
    [
        'secret' => 'secret',
        'parameters' => ['method' => 'auth.getSession', 'token' => 'foo', 'format' => 'json', 'api_key' => 'key'],
    ],
    [
        'secret' => 'secret',
        'parameters' => [
            'method' => 'track.scrobble',
            'artist' => 'Sigur Rós',
            'track' => 'Glósóli & more',
            'timestamp' => 100,
            'sk' => 'my_key',
            'album' => 'Takk...',
            'api_key' => 'key',
        ],
    ],
    [
        'secret' => 's3cr3t with spaces',
        'parameters' => [
            'method' => 'track.updateNowPlaying',
            'artist' => 'foo',
            'track' => 'bar',
            'duration' => 225.123,
            'sk' => 'my_key',
            'api_key' => 'key',
        ],
    ],
    [
        'secret' => 'secret',
        'parameters' => [
            'method' => 'track.updateNowPlaying',
            'artist' => 'foo',
            'track' => 'bar',
            'duration' => 10.0,
            'sk' => 'my_key',
            'api_key' => 'key',
        ],
    ],
];

$createSignature = new ReflectionMethod(LastfmAuthenticator::class, 'createSignature');
$signatures = array_map(static fn (array $case): array => [
    ...$case,
    'signature' => $createSignature->invoke(new LastfmAuthenticator('key', $case['secret']), $case['parameters']),
], $signatureCases);

$lastfmTexts = [
    null,
    '',
    'Quisque ut nisi. <a href="https://www.last.fm/music/Kamelot">Read more on Last.fm</a>',
    "First line\nSecond line\r\nThird line\n\nNew paragraph. Read more on Last.fm.",
    'Tom &amp; Jerry &quot;quoted&quot; &#39;single&#39; &eacute;t&eacute; &hellip; &apos;apos&apos; &nbsp;nbsp',
    '<b>Bold</b> and <i>italic</i> and a < b and c > d <!-- comment --> end',
    "  padded text  \n",
    'Kamelot is a band. User-contributed text is available under the Creative Commons By-SA License; additional terms may apply.',
    '&lt;script&gt;alert(1)&lt;/script&gt;Escaped markup',
    'Sigur Rós — 日本語 🎵',
    '<a href="https://www.last.fm/music/X">Read more on Last.fm</a>. User-contributed text is available under the Creative Commons By-SA License; additional terms may apply.',
    "Line with tab\tand\x0Bvertical tab",
];

$lastfmText = new ReflectionMethod(GetArtistInfoRequest::class, 'formatLastFmText');
$lastfm = array_map(static function (?string $text) use ($lastfmText): array {
    $formatted = $lastfmText->invoke(null, $text);
    $info = ArtistInformation::make(bio: ['summary' => $formatted, 'full' => $formatted]);

    return ['input' => $text, 'formatted' => $formatted, 'output' => $info->bio['summary']];
}, $lastfmTexts);

$htmls = [
    '',
    '   ',
    'Plain text',
    '<p>Hi <b>there</b></p>',
    '<p>One</p><p>Two</p>',
    '<script>alert(1)</script>ok',
    '<style>p{}</style>styled',
    '<a href="javascript:alert(1)">x</a>',
    '<a href="https://example.com/?a=1&b=2" target="_blank" rel="nofollow">link</a>',
    '<a href="mailto:a@b.c">mail</a>',
    '<a href="ftp://example.com">ftp</a>',
    '<a>no href</a>',
    '<div>block</div>',
    '<img src="x.png" alt="x">',
    'Tom & Jerry',
    '5 < 6 and 7 > 3',
    'line<br>break<br/>again<br />end',
    "nbsp\u{00a0}here",
    '<h1>Title</h1><h2>Sub</h2><h3>Subsub</h3><h4>Deep</h4>',
    '<ul><li>a</li><li>b</li></ul><ol><li>c</li></ol>',
    '<b>unclosed bold',
    '<p></p>',
    '<p> </p>',
    '<br>',
    '"double" and \'single\' quotes',
    '<span style="color:red">styled span</span>',
    '<!-- comment -->text',
    '<strong>s</strong><em>e</em><i>i</i><u>u</u><s>s</s>',
    '<P CLASS="x">Upper</P>',
    "Multi\nline\n\ntext",
    'Sigur Rós — 日本語 🎵',
    '<p onclick="x()">handler</p>',
    '<a href="https://e.com/x"><b>bold link</b></a>',
    '&amp; &lt; &gt; &quot; &copy; &#169; &unknown;',
    '<table><tr><td>cell</td></tr></table>',
];

$sanitizer = new RichTextSanitizer();
$sanitized = array_map(static fn (string $html): array => [
    'input' => $html,
    'output' => $sanitizer->sanitize($html),
], $htmls);

config(['koel.services.lastfm.key' => 'key', 'koel.services.lastfm.secret' => 'secret']);

/** A song as the tests create it: artist "Sigur Rós", album $albumName, 225.123 seconds. */
$song = static function (string $albumName): Song {
    $song = new Song(['title' => 'Glósóli & more', 'length' => 225.123, 'artist_name' => 'Sigur Rós']);
    $song->setRelation('artist', new Artist(['name' => 'Sigur Rós']));
    $song->setRelation('album', new Album(['name' => $albumName]));

    return $song;
};

$user = new User();
$user->preferences->lastFmSessionKey = 'my_key';

$album = new Album(['name' => 'Epica']);
$album->setRelation('artist', new Artist(['name' => 'Kamelot']));

$sent = static function (Request $request): array {
    $connector = new LastfmConnector();
    $connector->withMockClient(new MockClient([MockResponse::make()]));
    $psr = $connector->send($request)->getPsrRequest();

    return [
        'method' => $psr->getMethod(),
        'uri' => (string) $psr->getUri(),
        'body' => (string) $psr->getBody(),
    ];
};

$requests = [
    'artist_info' => $sent(new GetArtistInfoRequest('Sigur Rós')),
    'album_info' => $sent(new GetAlbumInfoRequest($album)),
    'session_key' => $sent(new GetSessionKeyRequest('foo')),
    'scrobble' => $sent(new ScrobbleRequest($song('Takk...'), $user, 100)),
    'scrobble_unknown_album' => $sent(new ScrobbleRequest($song(Album::UNKNOWN_NAME), $user, 100)),
    'love' => $sent(new ToggleLoveTrackRequest($song('Takk...'), $user, true)),
    'unlove' => $sent(new ToggleLoveTrackRequest($song('Takk...'), $user, false)),
    'update_now_playing' => $sent(new UpdateNowPlayingRequest($song('Takk...'), $user)),
    'update_now_playing_unknown_album' => $sent(new UpdateNowPlayingRequest($song(Album::UNKNOWN_NAME), $user)),
];

echo
    json_encode(
        [
            'requests' => $requests,
            'signatures' => $signatures,
            'lastfm_text' => $lastfm,
            'sanitized' => $sanitized,
            'authorization_url' => [
                'key' => 'key',
                'callback' => 'http://localhost/lastfm/callback?state=abc+/def',
                'url' => Uri::of('https://www.last.fm/api/auth/')->withQuery([
                    'api_key' => 'key',
                    'cb' => 'http://localhost/lastfm/callback?state=abc+/def',
                ])->value(),
            ],
        ],
        JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE,
    ) . PHP_EOL
;
