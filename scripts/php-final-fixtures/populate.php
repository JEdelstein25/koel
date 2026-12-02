<?php

/**
 * Adds representative data to a freshly migrated and seeded database through the legacy
 * koel app's own services, so the rows look exactly like the ones the last PHP release
 * writes. Run by build.sh with DB_* and APP_KEY set in the environment.
 *
 * Usage: php populate.php <legacy-koel-path> <media-path>
 */

use App\Enums\Acl\Role;
use App\Models\Album;
use App\Models\Podcast;
use App\Models\Song;
use App\Services\FavoriteService;
use App\Services\InteractionService;
use App\Services\Playlist\PlaylistCollaborationService;
use App\Services\Playlist\PlaylistService;
use App\Services\Podcast\PodcastService;
use App\Services\RadioService;
use App\Services\SettingService;
use App\Services\UserService;
use App\Values\Playlist\PlaylistCreateData;
use App\Values\Radio\RadioStationCreateData;
use App\Values\User\UserCreateData;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Facades\Artisan;

[, $legacy, $mediaPath] = $argv;

require $legacy . '/vendor/autoload.php';
$app = require $legacy . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

// Laravel's exception handler would print an uncaught exception and still exit 0.
set_exception_handler(static function (Throwable $e): never {
    fwrite(STDERR, (string) $e . PHP_EOL);
    exit(1);
});

$users = app(UserService::class);

// The first user created becomes the owner of the default organization.
$admin = $users->createUser(UserCreateData::make('Fixture Admin', 'admin@koel.test', 'admin-password', Role::ADMIN));
$user = $users->createUser(UserCreateData::make('Fixture User', 'user@koel.test', 'user-password', Role::USER));

// Integration tokens that the legacy app stores Crypt-encrypted in users.preferences.
foreach ([[$admin, 'admin'], [$user, 'user']] as [$owner, $label]) {
    $users->savePreference($owner, 'lastfm_session_key', "lastfm-session-key-of-$label");
    $users->savePreference($owner, 'listenbrainz_token', "listenbrainz-token-of-$label");
}

// Every user gets a Subsonic API key from UserObserver on creation; fail loudly if not.
foreach ([$admin, $user] as $owner) {
    throw_unless($owner->refresh()->subsonic_api_key, RuntimeException::class, "No Subsonic API key for $owner->email");
}

app(SettingService::class)->updateMediaPath($mediaPath);
$exitCode = Artisan::call('koel:scan', ['--owner' => $admin->id, '--jobs' => 1, '--no-interaction' => true]);
throw_unless($exitCode === 0, RuntimeException::class, 'koel:scan failed: ' . Artisan::output());

$songs = Song::query()->orderBy('path')->get();
throw_if($songs->count() < 3, RuntimeException::class, 'Expected at least 3 scanned songs');

$playlist = app(PlaylistService::class)->createPlaylist(
    PlaylistCreateData::make(
        name: 'Fixture Playlist',
        description: 'Shared with the fixture user',
        playableIds: $songs->take(3)->pluck('id')->all(),
    ),
    $admin,
);

$collaboration = app(PlaylistCollaborationService::class);
$collaboration->acceptUsingToken($collaboration->createToken($playlist)->token, $user);

$favorites = app(FavoriteService::class);
$favorites->toggleFavorite($songs[0], $user);
$favorites->toggleFavorite($songs[1], $admin);
$favorites->toggleFavorite(Album::query()->whereNot('name', 'Unknown Album')->firstOrFail(), $admin);

app(InteractionService::class)->increasePlayCount($songs[0], $user);

// Adding a podcast through PodcastService::addPodcast() fetches its feed from the internet,
// so the podcast and an episode are created with the legacy factories instead.
$podcast = Podcast::factory()->create([
    'title' => 'Fixture Podcast',
    'url' => 'https://podcast.koel.test/feed.xml',
    'added_by' => $admin->id,
]);
Song::factory()->asEpisode()->create(['podcast_id' => $podcast->id, 'title' => 'Fixture Episode']);
$podcasts = app(PodcastService::class);
$podcasts->subscribeUserToPodcast($admin, $podcast);
$podcasts->subscribeUserToPodcast($user, $podcast);

app(RadioService::class)->createRadioStation(
    RadioStationCreateData::make(
        url: 'https://radio.koel.test/stream',
        name: 'Fixture Radio',
        description: 'A radio station row',
        isPublic: true,
        homepageUrl: 'https://radio.koel.test',
    ),
    $admin,
);

printf("Populated: %d users, %d songs, playlist %s, podcast %s\n", 2, $songs->count(), $playlist->id, $podcast->id);
