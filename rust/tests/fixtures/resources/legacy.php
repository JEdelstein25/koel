<?php

/**
 * The legacy app's side of tests/resources.rs, run inside the legacy checkout against the test's
 * database. Reads {"users": {name: email}, "playlist": id, "cases": [...]} on stdin, renders each
 * case with PHP's resource, and prints {case name: the response body PHP sends}.
 *
 * Each embed_stream_url, which PHP signs for a day from now, is replaced by "stream:<song id>":
 * the signer is another task's, and the key's place and presence are what this checks.
 */

use App\Enums\LibraryStatisticUnit;
use App\Facades\License;
use App\Http\Resources\AlbumResource;
use App\Http\Resources\ArtistResource;
use App\Http\Resources\CollaborativeSongResource;
use App\Http\Resources\ExcerptSearchResource;
use App\Http\Resources\FolderResource;
use App\Http\Resources\GenreResource;
use App\Http\Resources\LibraryStatisticResource;
use App\Http\Resources\SongFileResource;
use App\Http\Resources\SongResource;
use App\Models\Album;
use App\Models\Artist;
use App\Models\Embed;
use App\Models\Folder;
use App\Models\Playlist;
use App\Models\Song;
use App\Models\User;
use App\Repositories\SongRepository;
use App\Services\License\CommunityLicenseService;
use App\Values\ExcerptSearchResult;
use App\Values\GenreSummary;
use App\Values\Statistics\LibraryStatistic;
use Carbon\Carbon;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Http\Request;
use Illuminate\Support\Facades\Auth;
use Tests\Fakes\FakePlusLicenseService;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

$input = json_decode(stream_get_contents(STDIN), true);
Carbon::setTestNow(Carbon::parse($input['now'], 'UTC'));
config(['koel.cdn.url' => $input['cdn_url'], 'filesystems.disks.images.url' => null]);

$users = array_map(static fn (string $email) => User::query()->where('email', $email)->firstOrFail(), $input['users']);
$output = [];

foreach ($input['cases'] as $case) {
    License::clearResolvedInstances();
    License::swap(
        $case['edition'] === 'plus' ? app(FakePlusLicenseService::class) : app(CommunityLicenseService::class),
    );
    config(['koel.services.musicbrainz.enabled' => $case['musicbrainz']]);

    $viewer = $case['viewer'] ? $users[$case['viewer']] : null;
    $viewer ? Auth::setUser($viewer) : Auth::forgetUser();

    $request = Request::create('/api/resources');
    if ($case['embed']) {
        $route = clone app('router')->getRoutes()->getByName('embeds.payload');
        $route->bind($request);
        $embed = new Embed();
        $embed->id = 'embed-id';
        $route->setParameter('embed', $embed);
        $route->setParameter('options', 'options');
        $request->setRouteResolver(static fn () => $route);
    }
    $request->setUserResolver(static fn () => $viewer);
    app()->instance('request', $request);

    $song = static function (string $id) use ($case, $viewer): Song {
        if (!$case['user_context']) {
            return Song::query()->whereKey($id)->firstOrFail();
        }

        return Song::query(user: $viewer)->withUserContext()->whereKey($id)->firstOrFail();
    };
    $album = static fn (string $id) => Album::query()->withUserContext(user: $viewer)->whereKey($id)->firstOrFail();
    $artist = static fn (string $id) => Artist::query()->withUserContext(user: $viewer)->whereKey($id)->firstOrFail();

    $resource = match ($case['resource']) {
        'song' => SongResource::make($song($case['id']))->for($viewer ?? new User()),
        'song_file' => SongFileResource::make($song($case['id']))->for($viewer),
        'collaborative_song' => CollaborativeSongResource::make(
            app(SongRepository::class)
                ->getByPlaylist(Playlist::query()->findOrFail($input['playlist']), $viewer)
                ->firstOrFail(static fn (Song $row) => $row->id === $case['id']),
        )->for($viewer),
        'album' => AlbumResource::make($album($case['id']))->for($viewer ?? new User()),
        'artist' => ArtistResource::make($artist($case['id']))->for($viewer ?? new User()),
        'folder' => FolderResource::make(Folder::query()->findOrFail($case['id'])),
        'genre' => GenreResource::make(GenreSummary::make('genre-public-id', 'Rock/Ambient', 3, $case['length'])),
        'library_statistic' => LibraryStatisticResource::make(
            $case['id'] === 'storage'
                ? LibraryStatistic::make('storage', 'Storage used', 1024, LibraryStatisticUnit::BYTES, 1024, 2048)
                : LibraryStatistic::make('songs', 'Songs', 701),
        ),
        'excerpt_search' => ExcerptSearchResource::make(ExcerptSearchResult::make(
            collect([$song($case['songs'][0])]),
            collect([$artist($case['artists'][0])]),
            collect([$album($case['albums'][0])]),
            collect(),
            collect(),
        )),
    };

    $content = $resource->response($request)->getContent();
    $body = json_decode($content, true);
    if (isset($body['embed_stream_url'])) {
        $body['embed_stream_url'] = 'stream:' . $body['id'];
        $content = json_encode($body);
    }
    $output[$case['name']] = $content;
}

echo json_encode($output);
