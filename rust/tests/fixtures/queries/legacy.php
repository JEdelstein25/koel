<?php

/**
 * The legacy app's side of tests/queries.rs, run inside the legacy checkout against the test's
 * database. Reads a JSON list of user emails on stdin and prints, for each user and edition, what
 * PHP's builders return, in the shape queries.rs builds from the Rust queries.
 */

use App\Facades\License;
use App\Models\Album;
use App\Models\Artist;
use App\Models\Podcast;
use App\Models\RadioStation;
use App\Models\Song;
use App\Models\User;
use Illuminate\Contracts\Console\Kernel;
use Tests\Fakes\FakePlusLicenseService;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

$time = static fn ($value): ?string => $value === null ? null : (string) $value;
$views = [];

foreach (json_decode(stream_get_contents(STDIN), true) as $email) {
    $user = User::query()->where('email', $email)->firstOrFail();

    foreach (['plus', 'community'] as $edition) {
        if ($edition === 'plus') {
            License::swap(app(FakePlusLicenseService::class));
        } else {
            License::clearResolvedInstances();
            License::swap(app(App\Services\License\CommunityLicenseService::class));
        }

        $songs = Song::query(user: $user)->withUserContext()->whereNotHidden()->sort(['title'], 'asc')->get();
        $albums = Album::query()->withUserContext(user: $user, includePlayCount: true)->sort('name', 'asc')->get();
        $artists = Artist::query()
            ->withUserContext(user: $user, includePlayCount: true)
            ->withAlbumCountIncludingAppearances()
            ->sort('name', 'asc')
            ->get();
        $stations = RadioStation::query()->withUserContext(user: $user)->orderBy('radio_stations.name')->get();
        $podcasts = Podcast::query()
            ->setScopedUser($user)
            ->subscribed()
            ->withUserContext(user: $user)
            ->orderBy('podcasts.title')
            ->get();

        $views[$email][$edition] = [
            'songs' => $songs->map(static fn (Song $song) => [
                'id' => $song->id,
                'favorite' => (bool) $song->favorite,
                'favorited_at' => $time($song->getRawOriginal('favorited_at')),
                'rating' => (int) $song->rating,
                'play_count' => (int) $song->play_count,
                'last_played_at' => $time($song->getRawOriginal('last_played_at')),
                'hidden' => (bool) $song->getRawOriginal('hidden'),
            ])->all(),
            'albums' => $albums->map(static fn (Album $album) => [
                'id' => $album->id,
                'favorite' => (bool) $album->favorite,
                'rating' => (int) $album->rating,
                'play_count' => (int) $album->play_count,
                'length' => (float) $album->length,
                'last_played_at' => $time($album->getRawOriginal('last_played_at')),
            ])->all(),
            'artists' => $artists->map(static fn (Artist $artist) => [
                'id' => $artist->id,
                'favorite' => (bool) $artist->favorite,
                'rating' => (int) $artist->rating,
                'play_count' => (int) $artist->play_count,
                'albums_count' => (int) $artist->albums_count,
                'album_cover' => $artist->getRawOriginal('album_cover'),
            ])->all(),
            'stations' => $stations->map(static fn (RadioStation $station) => [
                'id' => $station->id,
                'favorite' => (bool) $station->favorite,
            ])->all(),
            'podcasts' => $podcasts->map(static fn (Podcast $podcast) => [
                'id' => $podcast->id,
                'favorite' => (bool) $podcast->favorite,
                'rating' => (int) $podcast->rating,
            ])->all(),
        ];
    }
}

echo json_encode($views, JSON_PRESERVE_ZERO_FRACTION);
