<?php

/**
 * The legacy app's side of tests/smart_playlists.rs, run inside the legacy checkout against the
 * test's database. Reads the seed (user emails and smart playlist ids) as JSON on stdin and prints,
 * for each user and edition, each playlist's song ids in order from SmartPlaylistService::getSongs
 * and its SongRepository::getSmartPlaylistStats, or "error" when the query fails.
 */

use App\Facades\License;
use App\Models\Playlist;
use App\Models\User;
use App\Repositories\SongRepository;
use App\Services\Playlist\SmartPlaylistService;
use Illuminate\Contracts\Console\Kernel;
use Tests\Fakes\FakePlusLicenseService;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

$seed = json_decode(stream_get_contents(STDIN), true);
$attempt = static function (callable $call) {
    try {
        return $call();
    } catch (Throwable) {
        return 'error';
    }
};

$results = [];

foreach ($seed['emails'] as $email) {
    $user = User::query()->where('email', $email)->firstOrFail();

    foreach (['plus', 'community'] as $edition) {
        License::clearResolvedInstances();
        License::swap(
            $edition === 'plus'
                ? app(FakePlusLicenseService::class)
                : app(App\Services\License\CommunityLicenseService::class),
        );

        foreach ($seed['playlists'] as $name => $id) {
            $playlist = Playlist::query()->findOrFail($id);

            $results[$email][$edition][$name] = [
                'ids' => $attempt(
                    static fn () => app(SmartPlaylistService::class)->getSongs($playlist, $user)->pluck('id')->all(),
                ),
                'stats' => $attempt(
                    static fn () => app(SongRepository::class)->getSmartPlaylistStats($playlist, $user),
                ),
            ];
        }
    }
}

echo json_encode($results, JSON_PRESERVE_ZERO_FRACTION);
