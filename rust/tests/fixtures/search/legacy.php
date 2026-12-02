<?php

/**
 * The legacy app's side of tests/search.rs, run inside the legacy checkout against the test's
 * database.
 *
 *   php legacy.php   Writes a small library through the PHP models into a fresh TNTSearch index,
 *                    then searches every searchable model for each query in the JSON array on
 *                    stdin, as the repositories do (`Model::search($q)->take(1000)->keys()`), and
 *                    prints {"<query>": {"<Model>": [<toSearchableArray()>, ...]}}.
 */

use App\Models\Album;
use App\Models\Artist;
use App\Models\Genre;
use App\Models\Playlist;
use App\Models\Podcast;
use App\Models\RadioStation;
use App\Models\Song;
use App\Models\User;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Database\Eloquent\Model;
use Illuminate\Support\Facades\File;
use PhanAn\Poddle\Values\EpisodeMetadata;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

// The test's own index, so the legacy app's index in storage/ stays untouched...
$storage = sys_get_temp_dir() . '/koel-search-parity-' . getmypid();
File::deleteDirectory($storage);
File::ensureDirectoryExists($storage);
config(['scout.driver' => 'tntsearch', 'scout.tntsearch.storage' => $storage]);

$queries = json_decode(stream_get_contents(STDIN), true);

try {
    write();
    echo json_encode(search($queries));
} finally {
    File::deleteDirectory($storage);
}

function write(): void
{
    Model::unguard();
    $owner = User::query()->where('email', 'admin@koel.test')->firstOrFail();

    $artist = static fn (string $name): Artist => Artist::query()->firstOrCreate([
        'user_id' => $owner->id,
        'name' => $name,
    ]);
    $album = static fn (string $name, Artist $artist): Album => Album::query()->firstOrCreate([
        'user_id' => $owner->id,
        'artist_id' => $artist->id,
        'artist_name' => $artist->name,
        'name' => $name,
    ]);

    $sigur = $artist('Sigur Rós');
    $umo = $artist('Unknown Mortal Orchestra');
    $loveBand = $artist('The Love Band');
    $unknown = $artist(Artist::UNKNOWN_NAME);
    $various = $artist(Artist::VARIOUS_NAME);

    $takk = $album('Takk', $sigur);
    $loveSongs = $album('Love Songs', $loveBand);
    $two = $album('II', $umo);
    $summer = $album('Summer Hits', $various);
    $unknownAlbum = $album(Album::UNKNOWN_NAME, $unknown);

    foreach ([
        ['Glósóli', $takk],
        ['Hoppípolla', $takk],
        ['', $takk, '/music/Untitled Groove.mp3'],
        ['Love Me Do', $loveSongs],
        ['Lovely Day', $loveSongs],
        ['Ghosts of Love', $two],
        ['Unknown Pleasures', $summer],
        ['Summer Wind', $summer],
        ['Hello', $unknownAlbum],
    ] as $song) {
        Song::factory()->create([
            'album_id' => $song[1]->id,
            'title' => $song[0],
            'path' => $song[2] ?? '/music/' . uniqid('', true) . '.mp3',
            'owner_id' => $owner->id,
        ]);
    }

    Genre::get('Post-Rock');
    Genre::get('Love Metal');

    foreach ([
        ['Road Trip', 'Songs for the long road'],
        ['Love Mix',  ''],
    ] as [$name, $description]) {
        $playlist = Playlist::withoutSyncingToSearch(static function () use ($name, $description, $owner): Playlist {
            $playlist = Playlist::query()->create(['name' => $name, 'description' => $description]);
            $playlist->users()->attach($owner, ['role' => 'owner']);

            return $playlist;
        });
        $playlist->refresh()->searchable();
    }

    $podcast = Podcast::factory()->create([
        'title' => 'Coffee Hour',
        'author' => 'Jane Love',
        'description' => 'Mornings with coffee',
        'url' => 'https://example.com/coffee.xml',
        'added_by' => $owner->id,
        'metadata' => [
            'locked' => false,
            'guid' => 'coffee-hour',
            'author' => 'Jane Love',
            'copyright' => '',
            'txts' => [],
            'fundings' => [],
            'type' => 'episodic',
            'complete' => false,
        ],
    ]);
    Song::factory()
        ->asEpisode()
        ->create([
            'podcast_id' => $podcast->id,
            'title' => 'Episode One',
            'episode_metadata' => EpisodeMetadata::fromArray([
                'link' => 'https://example.com/1',
                'description' => 'A talk about café culture / news',
                'duration' => 10.0,
                'image' => 'https://example.com/1.jpg',
            ]),
        ]);

    RadioStation::factory()->create([
        'user_id' => $owner->id,
        'name' => 'Love FM',
        'description' => 'All love songs, all day',
        'url' => 'https://example.com/stream',
    ]);
}

function search(array $queries): array
{
    $results = [];

    foreach ($queries as $query) {
        foreach ([
            Song::class,
            Album::class,
            Artist::class,
            Genre::class,
            Playlist::class,
            Podcast::class,
            RadioStation::class,
        ] as $class) {
            $keys = $class::search($query)->take(1000)->keys()->all();
            $results[$query][class_basename($class)] = $class::query()
                ->whereIn((new $class())->getQualifiedKeyName(), $keys)
                ->get()
                ->map(static fn (Model $model) => $model->toSearchableArray())
                ->values()
                ->all();
        }
    }

    return $results;
}
