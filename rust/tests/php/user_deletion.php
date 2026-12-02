<?php

/**
 * The PHP half of tests/it/user_personal_data.rs and tests/it/user_deletion.rs. It boots the legacy koel app on the database that
 * DB_* in the environment names (a copy of the php-final fixture) from the legacy checkout it runs
 * in, and prints JSON.
 *
 * Usage:
 *   php user_deletion.php seed <favorites: 0|1>
 *     Adds two users, gone@ and keeper@, with fixed ids and the activity section #6 owns (see
 *     seed() below), and prints {"gone": <id>, "keeper": <id>}.
 *   php user_deletion.php delete <user-id>
 *     Deletes the user as DELETE /api/users/{id} does with the sync queue, and prints
 *     {"error": <message or null>}.
 *   php user_deletion.php dump [table...]
 *     Prints every row of the section's tables (or of the tables named) without their *_at columns, sorted.
 */

use App\Models\Organization;
use App\Models\Song;
use App\Models\User;
use App\Services\UserService;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Facades\DB;

[, $command] = $argv;
$legacy = getcwd();

require $legacy . '/vendor/autoload.php';
$app = require $legacy . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

set_exception_handler(static function (Throwable $e): never {
    fwrite(STDERR, (string) $e . PHP_EOL);
    exit(1);
});

const TABLES = [
    'users',
    'playlists',
    'playlist_user',
    'playlist_song',
    'playlist_folders',
    'playlist_playlist_folder',
    'playlist_collaboration_tokens',
    'favorites',
    'interactions',
    'plays',
    'ratings',
    'queue_states',
    'hidden_songs',
    'themes',
];

function seed(bool $favorites): array
{
    $now = '2026-01-02 03:04:05';
    $organization = Organization::default()->id;
    $songs = Song::query()->orderBy('id')->pluck('id')->all();
    $user = static fn (string $name) => DB::table('users')->insertGetId([
        'name' => $name,
        'email' => "$name@koel.test",
        'password' => 'x',
        'organization_id' => $organization,
        'public_id' => '00000000-0000-4000-8000-0000000000' . ($name === 'gone' ? '01' : '02'),
        'created_at' => $now,
        'updated_at' => $now,
    ]);
    $gone = $user('gone');
    $keeper = $user('keeper');

    $owned = '10000000-0000-4000-8000-000000000001';
    $smart = '10000000-0000-4000-8000-000000000002';
    $kept = '10000000-0000-4000-8000-000000000003';
    $folder = '20000000-0000-4000-8000-000000000001';
    $rules = json_encode([[
        'id' => '30000000-0000-4000-8000-000000000001',
        'rules' => [[
            'id' => '30000000-0000-4000-8000-000000000002',
            'model' => 'artist.name',
            'operator' => 'is',
            'value' => ['foo'],
        ]],
    ]]);

    DB::table('playlists')->insert([
        ['id' => $owned, 'name' => 'Gone', 'description' => '', 'rules' => null, 'cover' => 'gone-cover.webp'],
        ['id' => $smart, 'name' => 'Gone smart', 'description' => '', 'rules' => $rules, 'cover' => null],
        ['id' => $kept, 'name' => 'Kept', 'description' => '', 'rules' => null, 'cover' => 'kept-cover.webp'],
    ]);
    DB::table('playlist_user')->insert([
        ['playlist_id' => $owned, 'user_id' => $gone, 'role' => 'owner', 'position' => 0],
        ['playlist_id' => $smart, 'user_id' => $gone, 'role' => 'owner', 'position' => 1],
        ['playlist_id' => $owned, 'user_id' => $keeper, 'role' => 'collaborator', 'position' => 0],
        ['playlist_id' => $kept, 'user_id' => $keeper, 'role' => 'owner', 'position' => 1],
        ['playlist_id' => $kept, 'user_id' => $gone, 'role' => 'collaborator', 'position' => 2],
    ]);
    DB::table('playlist_song')->insert([
        ['playlist_id' => $owned, 'song_id' => $songs[0], 'user_id' => $gone, 'position' => 0],
        ['playlist_id' => $owned, 'song_id' => $songs[1], 'user_id' => $keeper, 'position' => 1],
        ['playlist_id' => $kept, 'song_id' => $songs[0], 'user_id' => $keeper, 'position' => 0],
        ['playlist_id' => $kept, 'song_id' => $songs[1], 'user_id' => $gone, 'position' => 1],
        ['playlist_id' => $kept, 'song_id' => $songs[2], 'user_id' => $keeper, 'position' => 2],
    ]);
    DB::table('playlist_folders')->insert(['id' => $folder, 'name' => 'Gone folder', 'user_id' => $gone]);
    DB::table('playlist_playlist_folder')->insert(['folder_id' => $folder, 'playlist_id' => $owned]);
    DB::table('playlist_collaboration_tokens')->insert([
        ['playlist_id' => $owned, 'token' => '40000000-0000-4000-8000-000000000001'],
        ['playlist_id' => $kept, 'token' => '40000000-0000-4000-8000-000000000002'],
    ]);

    foreach ([$gone, $keeper] as $id) {
        DB::table('interactions')->insert(['user_id' => $id, 'song_id' => $songs[0], 'play_count' => 3]);
        DB::table('plays')->insert(['user_id' => $id, 'song_id' => $songs[0], 'played_at' => $now]);
        DB::table('ratings')->insert([
            'user_id' => $id,
            'rateable_type' => 'playable',
            'rateable_id' => $songs[0],
            'rating' => 4,
        ]);
        DB::table('hidden_songs')->insert(['user_id' => $id, 'song_id' => $songs[3]]);
        DB::table('queue_states')->insert([
            'user_id' => $id,
            'song_ids' => json_encode([$songs[0]]),
            'current_song_id' => $songs[0],
            'playback_position' => 12,
        ]);
        DB::table('themes')->insert([
            'id' => sprintf('01kbtheme%017d', $id),
            'user_id' => $id,
            'name' => 'Theme',
            'thumbnail' => "theme-$id-thumb.webp",
            'properties' => json_encode(['--bg-image' => "theme-$id.webp"]),
        ]);
    }

    // The keeper's first, so it gets the same id whether gone@ has a favorite or not.
    foreach ($favorites ? [$keeper, $gone] : [$keeper] as $id) {
        DB::table('favorites')->insert([
            'user_id' => $id,
            'favoriteable_type' => 'playable',
            'favoriteable_id' => $songs[0],
            'position' => 0,
            'created_at' => $now,
        ]);
    }

    return ['gone' => $gone, 'keeper' => $keeper];
}

$output = match ($command) {
    'seed' => seed((bool) $argv[2]),
    'delete' => (static function () use ($argv): array {
        try {
            app(UserService::class)->scheduleUserDeletion(User::query()->findOrFail($argv[2]));

            return ['error' => null];
        } catch (Throwable $e) {
            return ['error' => $e->getMessage()];
        }
    })(),
    'dump' => collect(array_slice($argv, 2) ?: TABLES)
        ->mapWithKeys(static fn (string $table) => [
            $table => DB::table($table)
                ->get()
                ->map(
                    static fn (object $row) => collect((array) $row)
                        ->reject(
                            static fn ($_, string $column) => (
                                str_ends_with($column, '_at')
                                || in_array(
                                    $column,
                                    [
                                        'password',
                                        'remember_token',
                                        'subsonic_api_key',
                                        'subsonic_api_key_hash',
                                        'preferences',
                                    ],
                                    true,
                                )
                            ),
                        )
                        ->map(static fn ($value) => is_int($value) || is_float($value) ? (string) $value : $value)
                        ->sortKeys()
                        ->all(),
                )
                ->sortBy(static fn (array $row) => json_encode($row))
                ->values()
                ->all(),
        ])->all(),
};

echo json_encode($output);
