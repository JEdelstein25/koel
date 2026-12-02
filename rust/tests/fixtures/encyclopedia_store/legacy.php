<?php

/**
 * The legacy app's side of tests/encyclopedia_store.rs, run inside the legacy checkout against the
 * test's database.
 *
 *   php legacy.php write   Fills the encyclopedia store through PHP's own code: GetMbidForArtist
 *                          (an MBID, and the nothing-found sentinel), the Wikipedia page summary
 *                          step, LastfmService's artist and album information (all on faked HTTP
 *                          answering with tests/fixtures), a string with a NUL byte, and an object.
 *                          Prints {name: {parts, value}}, value being what the store gives back
 *                          (no value for the object).
 *   php legacy.php read    Reads {name: parts} on stdin and prints {name: value} as PHP's store
 *                          reads it, plus {name}.made, ArtistInformation::make(...$stored) or
 *                          AlbumInformation::make(...$stored) as an array, for the Last.fm names.
 */

use App\Http\Integrations\Lastfm\Requests\GetAlbumInfoRequest;
use App\Http\Integrations\Lastfm\Requests\GetArtistInfoRequest;
use App\Http\Integrations\MusicBrainz\MusicBrainzConnector;
use App\Http\Integrations\MusicBrainz\Requests\SearchForArtistRequest;
use App\Http\Integrations\Wikipedia\Requests\GetPageSummaryRequest;
use App\Http\Integrations\Wikipedia\WikipediaConnector;
use App\Models\Album;
use App\Models\Artist;
use App\Pipelines\Encyclopedia\GetMbidForArtist;
use App\Pipelines\Encyclopedia\GetWikipediaPageSummaryUsingPageTitle;
use App\Services\Integrations\LastfmService;
use App\Services\Integrations\MusicBrainzRateLimiter;
use App\Values\Album\AlbumInformation;
use App\Values\Artist\ArtistInformation;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Facades\Cache;
use Saloon\Http\Faking\MockResponse;
use Saloon\Laravel\Facades\Saloon;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

echo json_encode(match ($argv[1]) {
    'write' => write(),
    'read' => read(json_decode(stream_get_contents(STDIN), true)),
}, JSON_PRESERVE_ZERO_FRACTION);

function fixture(string $path): string
{
    return file_get_contents(base_path("tests/fixtures/$path"));
}

function write(): array
{
    app()->instance(MusicBrainzRateLimiter::class, new MusicBrainzRateLimiter(requestIntervalSeconds: 0));
    config(['koel.services.lastfm.key' => 'key', 'koel.services.lastfm.secret' => 'secret']);

    $parts = [
        'artist_mbid' => ['artist mbid', 'Skid Row'],
        'nothing_found' => ['artist mbid', 'Nobody At All'],
        'wikipedia_summary' => ['wikipedia page summary from page title', 'Skid Row (American band)'],
        'lastfm_artist' => ['lastfm artist information', 'Kamelot'],
        'lastfm_album' => ['lastfm album information', 'Epica', 'Kamelot'],
        'nul' => ['nul byte'],
        'object' => ['an object'],
    ];

    $next = static fn ($value) => $value;
    $musicbrainz = app(MusicBrainzConnector::class);

    Saloon::fake([
        SearchForArtistRequest::class => MockResponse::make(body: fixture('musicbrainz/artist-search.json')),
    ]);
    (new GetMbidForArtist($musicbrainz))('Skid Row', $next);

    Saloon::fake([SearchForArtistRequest::class => MockResponse::make(body: ['artists' => []])]);
    (new GetMbidForArtist($musicbrainz))('Nobody At All', $next);

    Saloon::fake([
        GetPageSummaryRequest::class => MockResponse::make(body: fixture('wikipedia/artist-page-summary.json')),
    ]);
    (new GetWikipediaPageSummaryUsingPageTitle(app(WikipediaConnector::class)))('Skid Row (American band)', $next);

    Saloon::fake([
        GetArtistInfoRequest::class => MockResponse::make(body: fixture('lastfm/artist.json')),
        GetAlbumInfoRequest::class => MockResponse::make(body: fixture('lastfm/album.json')),
    ]);
    $kamelot = Artist::factory()->make(['name' => 'Kamelot']);
    $epica = Album::factory()->make(['name' => 'Epica'])->setRelation('artist', $kamelot);
    app(LastfmService::class)->getArtistInformation($kamelot);
    app(LastfmService::class)->getAlbumInformation($epica);

    Cache::store('encyclopedia')->forever(cache_key(...$parts['nul']), "before\0after");
    Cache::store('encyclopedia')->forever(cache_key(...$parts['object']), new ArrayObject(['a' => 1]));

    return collect($parts)->map(static fn (array $parts, string $name) => (
        $name === 'object'
            ? ['parts' => $parts]
            : ['parts' => $parts, 'value' => Cache::store('encyclopedia')->get(cache_key(...$parts))]
    ))->all();
}

function read(array $entries): array
{
    $read = [];

    foreach ($entries as $name => $parts) {
        $read[$name] = Cache::store('encyclopedia')->get(cache_key(...$parts));
    }

    $read['lastfm_artist.made'] = ArtistInformation::make(...$read['lastfm_artist'])->toArray();
    $read['lastfm_album.made'] = AlbumInformation::make(...$read['lastfm_album'])->toArray();

    return $read;
}
