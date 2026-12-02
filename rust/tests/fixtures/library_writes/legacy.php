<?php

/**
 * The legacy app's side of tests/library_writes.rs, run inside the legacy checkout against the
 * test's database.
 *
 *   php legacy.php write   Makes the test's library writes through the PHP models, so the
 *                          observers keep their rules. The Rust test makes the same writes.
 *   php legacy.php dump    Prints the rows those writes leave, keyed by name or path instead of
 *                          ids, with timestamps as set or not and a genre's public_id as whether
 *                          it is a lowercase ULID.
 */

use App\Models\Album;
use App\Models\Artist;
use App\Models\Folder;
use App\Models\Genre;
use App\Models\Song;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Facades\DB;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

// The observers look for image files on the images disk, whose directory under public/ may not
// exist in the checkout.
config(['filesystems.disks.images.root' => sys_get_temp_dir() . '/koel-library-writes-images']);

// AlbumObserver::saved queues thumbnail and small-cover jobs (#111's), which would only fail on
// covers that don't exist.
$app->instance('Dispatcher', new class {
    public function dispatch(object $job): mixed
    {
        return null;
    }
});

echo
    json_encode(match ($argv[1]) {
        'write' => write(),
        'dump' => dump(),
    })
;

function write(): array
{
    $ownerId = DB::table('users')->min('id');

    $artist = Artist::query()->create(['user_id' => $ownerId, 'name' => 'The Lw Artist']);
    $other = Artist::query()->create(['user_id' => $ownerId, 'name' => 'Lw Other Artist']);
    $album = Album::query()->create([
        'user_id' => $ownerId,
        'artist_id' => $artist->id,
        'artist_name' => $artist->name,
        'name' => 'Lw Album',
    ]);
    DB::table('albums')->where('id', $album->id)->update(['cover' => 'lw-cover.jpg', 'small_cover' => 'lw-small.jpg']);
    $album->refresh();
    $second = Album::query()->create([
        'user_id' => $ownerId,
        'artist_id' => $artist->id,
        'artist_name' => $artist->name,
        'name' => 'Lw Second Album',
    ]);

    $song = static fn (array $attributes) => Song::query()->create([
        'owner_id' => $ownerId,
        'artist_id' => $artist->id,
        'artist_name' => $artist->name,
        'album_id' => $album->id,
        'album_name' => $album->name,
        'length' => 1,
        'lyrics' => '',
        'mtime' => 1,
        ...$attributes,
    ]);

    $untagged = $song(['title' => 'The Song &amp; Dance', 'path' => '/lw/a.mp3']);
    $tagged = $song(['title' => 'The Tagged', 'title_sort' => 'Tagged, Sort', 'path' => '/lw/b.mp3']);
    $untitled = $song(['title' => '', 'path' => '/lw/El Niño.flac']);
    $explicit = $song([
        'album_id' => $second->id,
        'album_name' => $second->name,
        'title' => 'An Edit',
        'path' => '/lw/d.mp3',
    ]);
    $song([
        'artist_id' => $other->id,
        'artist_name' => $other->name,
        'album_id' => null,
        'album_name' => null,
        'title' => 'Los Lobos',
        'path' => '/lw/e.mp3',
    ]);

    $untagged->update(['title' => 'A New Title', 'path' => '/lw/a2.mp3']);
    $tagged->update(['title' => 'Other Title']);
    $untitled->update(['title' => 'The Title']);
    $explicit->update(['title' => 'Another Edit', 'title_sort' => 'Explicit']);

    $album->update(['name' => 'Lw Renamed Album']);
    $album->update(['cover' => 'lw-new-cover.jpg']);
    $artist->update(['name' => 'The Lw Renamed Artist']);
    $other->update(['description' => 'Not renamed']);

    Folder::query()->create(['path' => 'lw/Jazz']);
    Folder::query()->create(['path' => 'lw/Rock', 'hash' => 'explicit-hash']);
    Genre::query()->create(['name' => 'Lw Jazz']);

    return [];
}

function dump(): array
{
    $set = static fn ($value) => $value !== null;
    $artistName = static fn (?string $id) => $id ? DB::table('artists')->where('id', $id)->value('name') : null;
    $albumName = static fn (?string $id) => $id ? DB::table('albums')->where('id', $id)->value('name') : null;

    return [
        'artists' => DB::table('artists')
            ->where('name', 'like', '%Lw%')
            ->orderBy('name')
            ->get()
            ->map(static fn ($row) => [
                'name' => $row->name,
                'image' => $row->image,
                'mbid' => $row->mbid,
                'description' => $row->description,
                'created_at' => $set($row->created_at),
                'updated_at' => $set($row->updated_at),
            ])
            ->all(),
        'albums' => DB::table('albums')
            ->where('name', 'like', 'Lw%')
            ->orderBy('name')
            ->get()
            ->map(static fn ($row) => [
                'name' => $row->name,
                'artist' => $artistName($row->artist_id),
                'artist_name' => $row->artist_name,
                'cover' => $row->cover,
                'small_cover' => $row->small_cover,
                'created_at' => $set($row->created_at),
                'updated_at' => $set($row->updated_at),
            ])
            ->all(),
        'songs' => DB::table('songs')
            ->where('path', 'like', '/lw/%')
            ->orderBy('path')
            ->get()
            ->map(static fn ($row) => [
                'path' => $row->path,
                'path_hash' => $row->path_hash,
                'title' => $row->title,
                'title_sort' => $row->title_sort,
                'artist' => $artistName($row->artist_id),
                'artist_name' => $row->artist_name,
                'album' => $albumName($row->album_id),
                'album_name' => $row->album_name,
                'created_at' => $set($row->created_at),
                'updated_at' => $set($row->updated_at),
            ])
            ->all(),
        'folders' => DB::table('folders')
            ->where('path', 'like', 'lw/%')
            ->orderBy('path')
            ->get()
            ->map(static fn ($row) => ['path' => $row->path, 'hash' => $row->hash])
            ->all(),
        'genres' => DB::table('genres')
            ->where('name', 'like', 'Lw%')
            ->orderBy('name')
            ->get()
            ->map(static fn ($row) => [
                'name' => $row->name,
                'public_id_is_ulid' => (bool) preg_match('/^[0-9a-z]{26}$/', $row->public_id),
            ])
            ->all(),
    ];
}
