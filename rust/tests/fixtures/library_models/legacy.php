<?php

/**
 * The legacy app's side of tests/library_models.rs, run inside the legacy checkout against the
 * test's database.
 *
 *   php legacy.php write   Writes library rows through the PHP models, including stored values
 *                          koel only gets from older releases or other writers, and prints the
 *                          keys of what it wrote as {"songs": [...], "albums": [...], ...}.
 *   php legacy.php read    Reads the keys on stdin (the same shape) and prints each row as the
 *                          PHP models read it, cast field by cast field.
 */

use App\Models\Album;
use App\Models\Artist;
use App\Models\DuplicateUpload;
use App\Models\Folder;
use App\Models\Genre;
use App\Models\Podcast;
use App\Models\ScannedFile;
use App\Models\Song;
use App\Models\SongAnalysis;
use App\Models\Transcode;
use App\Values\SongStorageMetadata\S3CompatibleMetadata;
use App\Values\SongStorageMetadata\SongStorageMetadata;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Str;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

echo json_encode(match ($argv[1]) {
    'write' => write(),
    'read' => read(json_decode(stream_get_contents(STDIN), true)),
}, JSON_PRESERVE_ZERO_FRACTION);

function write(): array
{
    $ownerId = DB::table('users')->min('id');
    $podcastId = Podcast::query()->value('id');

    $artist = Artist::query()->create(['user_id' => $ownerId, 'name' => 'Sigur R&oacute;s']);
    $unnamed = Artist::query()->create(['user_id' => $ownerId, 'name' => '']);
    $various = Artist::query()->create(['user_id' => $ownerId, 'name' => Artist::VARIOUS_NAME, 'mbid' => 'mbid-1']);

    $album = Album::query()->create([
        'user_id' => $ownerId,
        'artist_id' => $artist->id,
        'artist_name' => $artist->name,
        'name' => 'Takk &amp; more',
        'year' => 2005,
        'description' => 'An album',
    ]);
    // Set without the observer, which would queue thumbnail jobs for a cover file that doesn't exist.
    DB::table('albums')
        ->where('id', $album->id)
        ->update(['cover' => 'cover.with.dots.jpg', 'small_cover' => 'small.jpg']);
    $unknown = Album::query()->create([
        'user_id' => $ownerId,
        'artist_id' => $various->id,
        'artist_name' => $various->name,
        'name' => Album::UNKNOWN_NAME,
    ]);

    $root = Folder::query()->create(['path' => '__KOEL_UPLOADS_$42__']);
    $child = Folder::query()->create(['path' => '__KOEL_UPLOADS_$42__/Takk', 'parent_id' => $root->id]);
    $plain = Folder::query()->create(['path' => 'Music', 'hash' => 'explicit-hash']);

    $songs = [];
    $songs[] = Song::query()->create([
        'owner_id' => $ownerId,
        'artist_id' => $artist->id,
        'artist_name' => $artist->name,
        'album_id' => $album->id,
        'album_name' => $album->name,
        'folder_id' => $child->id,
        'title' => 'The Gl&oacute;s&oacute;li',
        'length' => 371.5,
        'track' => 2,
        'disc' => 1,
        'year' => 2005,
        'lyrics' => '[00:01.00]First<br>second<BR />third <b>bold</b> a < b <!-- note --> end',
        'path' => '/music/Takk/02 Glósóli.flac',
        'mtime' => 1_700_000_000,
        'hash' => 'hash-1',
        'file_size' => 12_345_678,
        'mime_type' => 'audio/flac',
        'is_public' => true,
        'mbid' => 'recording-mbid',
        'track_label' => 'A2',
    ]);
    $songs[] = Song::query()->create([
        'owner_id' => $ownerId,
        'artist_id' => $artist->id,
        'album_id' => $album->id,
        'title' => '',
        'title_sort' => 'Tagged Sort',
        'length' => 10,
        'lyrics' => '0',
        'path' => 's3://bucket/some/key.v2.mp3',
        'storage' => 's3',
        'mtime' => 1,
    ]);
    $songs[] = Song::query()->create([
        'owner_id' => $ownerId,
        'title' => 'Dropbox file',
        'length' => 1.25,
        'lyrics' => '',
        'path' => 'dropbox://folder/file.m4a',
        'storage' => 'dropbox',
        'mtime' => 2,
    ]);
    $songs[] = Song::query()->create([
        'owner_id' => $ownerId,
        'title' => 'Sftp file',
        'length' => 3,
        'lyrics' => '',
        'path' => 'sftp://srv/a.mp3',
        'storage' => 'sftp',
        'mtime' => 3,
    ]);
    $songs[] = Song::query()->create([
        'owner_id' => $ownerId,
        'title' => 'Malformed S3',
        'length' => 3,
        'lyrics' => '',
        'path' => 's3://bucket-without-key',
        'storage' => 's3-lambda',
        'mtime' => 4,
    ]);
    $episode = Song::query()->create([
        'podcast_id' => $podcastId,
        'title' => 'An episode',
        'length' => 1800,
        'lyrics' => '',
        'path' => 'https://example.com/episode.mp3',
        'mtime' => 5,
        'episode_guid' => 'guid-1',
        'episode_metadata' => [
            'link' => 'https://example.com/episode',
            'pub_date' => 'Fri, 1 Jan 2024 10:00:00 GMT',
            'description' => 'Episode description',
            'duration' => '1:02:03',
            'image' => 'https://example.com/e.jpg',
            'explicit' => 'yes',
            'transcripts' => [['url' => 'https://example.com/t.vtt', 'type' => 'text/vtt', 'language' => 'en']],
            'episode' => '12',
            'season' => 3,
            'type' => 'bonus',
            'block' => 'on',
        ],
    ]);
    $songs[] = $episode;

    // Stored values PHP's casts reject or repair, written past the casts.
    $raw = static function (array $attributes) use ($ownerId): string {
        $id = (string) Str::uuid7();
        DB::table('songs')->insert([
            'id' => $id,
            'owner_id' => $ownerId,
            'title' => 'Raw',
            'length' => 1,
            'lyrics' => '',
            'path' => '/raw/' . $id . '.mp3',
            'mtime' => 6,
            ...$attributes,
        ]);

        return $id;
    };
    $rawSongs = [
        $raw(['storage' => null, 'episode_metadata' => '{not json']),
        $raw(['storage' => 'bogus', 'episode_metadata' => '"a string"']),
        $raw(['storage' => '', 'title' => '0', 'path' => '/raw/.hidden']),
        $raw(['episode_metadata' => json_encode(['duration' => 'abc'])]),
        $raw(['episode_metadata' => json_encode(['transcripts' => null])]),
        $raw(['episode_metadata' => json_encode(['transcripts' => [['type' => 'text/vtt']]])]),
        $raw(['episode_metadata' => json_encode([
            'pub_date' => 'Mon, 31 Feb 2024 25:00:00 +02:00',
            'duration' => 90.5,
        ])]),
        $raw(['episode_metadata' => json_encode(['pub_date' => 'not a date'])]),
        $raw(['episode_metadata' => json_encode([
            'explicit' => 0,
            'block' => 'nope',
            'episode' => '7abc',
            'type' => 'full',
            'link' => 5,
        ])]),
        $raw(['episode_metadata' => '[1, 2]']),
    ];

    $rock = Genre::query()->create(['name' => 'Rock']);
    $ambient = Genre::query()->create(['name' => 'Ambient', 'public_id' => '01jgenrepublicid0000000000']);
    $songs[0]->genres()->sync([$rock->id, $ambient->id]);

    SongAnalysis::query()->create([
        'song_id' => $songs[0]->id,
        'loudness' => -9.5,
        'true_peak' => 0.0,
        'waveform' => [0.0, 0.25, 1.0, 0.125],
    ]);
    $transcode = Transcode::query()->create([
        'song_id' => $songs[0]->id,
        'location' => '/transcodes/128/x.m4a',
        'bit_rate' => 128,
        'hash' => 'transcode-hash',
        'file_size' => 1_000,
    ]);
    $preview = Transcode::query()->create([
        'song_id' => $songs[0]->id,
        'location' => '/transcodes/preview.m4a',
        'bit_rate' => 128,
        'hash' => 'preview-hash',
        'is_preview' => true,
    ]);

    $scanned = [
        ScannedFile::query()->create([
            'scan_id' => 'scan-1',
            'path' => '/music/a.mp3',
            'path_hash' => simple_hash('/music/a.mp3'),
            'type' => 'Success',
            'created_at' => now(),
        ])->id,
        ScannedFile::query()->create([
            'scan_id' => 'scan-1',
            'path' => '/music/b.mp3',
            'path_hash' => simple_hash('/music/b.mp3'),
            'type' => 'Error',
            'error' => 'Broken file',
        ])->id,
    ];

    $duplicates = [
        DuplicateUpload::query()->create([
            'user_id' => $ownerId,
            'existing_song_id' => $songs[0]->id,
            'file_name' => 'dupe.flac',
            'location' => '/uploads/dupe.flac',
            'storage' => 's3-lambda',
        ])->id,
        DuplicateUpload::query()->create([
            'user_id' => $ownerId,
            'location' => '/uploads/local.flac',
            'storage' => '',
        ])->id,
    ];

    return [
        'songs' => [...array_map(static fn (Song $song) => $song->id, $songs), ...$rawSongs],
        'albums' => [$album->id, $unknown->id],
        'artists' => [$artist->id, $unnamed->id, $various->id],
        'genres' => [$rock->id, $ambient->id],
        'folders' => [$root->id, $child->id, $plain->id],
        'scanned_files' => $scanned,
        'song_analyses' => [$songs[0]->id],
        'transcodes' => [$transcode->id, $preview->id],
        'duplicate_uploads' => $duplicates,
    ];
}

function read(array $keys): array
{
    return [
        'songs' => array_map(static fn ($id) => song(Song::query()->findOrFail($id)), $keys['songs']),
        'albums' => array_map(static fn ($id) => album(Album::query()->findOrFail($id)), $keys['albums']),
        'artists' => array_map(static fn ($id) => artist(Artist::query()->findOrFail($id)), $keys['artists']),
        'genres' => array_map(static fn ($id) => genre(Genre::query()->findOrFail($id)), $keys['genres']),
        'folders' => array_map(static fn ($id) => folder(Folder::query()->findOrFail($id)), $keys['folders']),
        'scanned_files' => array_map(static fn ($id) => scannedFile(ScannedFile::query()->findOrFail(
            $id,
        )), $keys['scanned_files']),
        'song_analyses' => array_map(static fn ($id) => analysis(SongAnalysis::query()->findOrFail(
            $id,
        )), $keys['song_analyses']),
        'transcodes' => array_map(static fn ($id) => transcode(Transcode::query()->findOrFail(
            $id,
        )), $keys['transcodes']),
        'duplicate_uploads' => array_map(static fn ($id) => duplicateUpload(DuplicateUpload::query()->findOrFail(
            $id,
        )), $keys['duplicate_uploads']),
    ];
}

function time_of($value): ?string
{
    return $value?->format('Y-m-d H:i:s');
}

function storageMetadata(SongStorageMetadata $metadata): array
{
    return [
        'kind' => class_basename($metadata),
        'path' => $metadata->getPath(),
        'bucket' => $metadata instanceof S3CompatibleMetadata ? $metadata->bucket : null,
    ];
}

function song(Song $song): array
{
    $genreIds = $song->genres->pluck('id')->sort()->values()->all();

    return [
        'id' => $song->id,
        'owner_id' => $song->owner_id,
        'artist_id' => $song->artist_id,
        'artist_name' => $song->artist_name,
        'album_id' => $song->album_id,
        'album_name' => $song->album_name,
        'folder_id' => $song->folder_id,
        'podcast_id' => $song->podcast_id,
        'title' => $song->title,
        'title_sort' => $song->title_sort,
        'length' => $song->length,
        'track' => $song->track,
        'track_label' => $song->track_label,
        'disc' => $song->disc,
        'year' => $song->year,
        'lyrics' => $song->lyrics,
        'path' => $song->path,
        'path_hash' => $song->path_hash,
        'mtime' => $song->mtime,
        'hash' => $song->hash,
        'file_size' => $song->file_size,
        'mime_type' => $song->mime_type,
        'storage' => $song->storage->value,
        'is_public' => $song->is_public,
        'mbid' => $song->mbid,
        'episode_guid' => $song->episode_guid,
        'episode_metadata' => $song->episode_metadata->toArray(),
        'created_at' => time_of($song->created_at),
        'updated_at' => time_of($song->updated_at),
        'type' => $song->type->value,
        'storage_metadata' => storageMetadata($song->storage_metadata),
        'is_stored_on_cloud' => $song->isStoredOnCloud(),
        'genre' => $song->genre,
        'genre_ids' => $genreIds,
        'artist' => $song->artist?->id,
        'album' => $song->album?->id,
        'folder' => $song->folder?->id,
        'analysis' => $song->analysis?->song_id,
        'preview' => $song->preview?->id,
    ];
}

function album(Album $album): array
{
    return [
        'id' => $album->id,
        'user_id' => $album->user_id,
        'artist_id' => $album->artist_id,
        'artist_name' => $album->artist_name,
        'name' => $album->name,
        'cover' => $album->cover,
        'small_cover' => $album->small_cover,
        'year' => $album->year,
        'mbid' => $album->mbid,
        'description' => $album->description,
        'created_at' => time_of($album->created_at),
        'updated_at' => time_of($album->updated_at),
        'thumbnail' => $album->thumbnail,
        'is_unknown' => $album->is_unknown,
        'artist' => $album->artist?->id,
        'song_ids' => $album->songs()->pluck('id')->sort()->values()->all(),
    ];
}

function artist(Artist $artist): array
{
    return [
        'id' => $artist->id,
        'user_id' => $artist->user_id,
        'name' => $artist->name,
        'image' => $artist->image,
        'mbid' => $artist->mbid,
        'description' => $artist->description,
        'created_at' => time_of($artist->created_at),
        'updated_at' => time_of($artist->updated_at),
        'is_unknown' => $artist->is_unknown,
        'is_various' => $artist->is_various,
        'is_standard' => $artist->is_standard,
        'album_ids' => $artist->albums()->pluck('id')->sort()->values()->all(),
    ];
}

function genre(Genre $genre): array
{
    return [
        'id' => $genre->id,
        'public_id' => $genre->public_id,
        'name' => $genre->name,
        'song_ids' => $genre->songs()->pluck('songs.id')->sort()->values()->all(),
    ];
}

function folder(Folder $folder): array
{
    return [
        'id' => $folder->id,
        'parent_id' => $folder->parent_id,
        'path' => $folder->path,
        'hash' => $folder->hash,
        'name' => $folder->name,
        'is_uploads_folder' => $folder->is_uploads_folder,
        'uploader_id' => $folder->uploader_id,
        'subfolder_ids' => $folder->subfolders->pluck('id')->all(),
    ];
}

function scannedFile(ScannedFile $file): array
{
    return [
        'id' => $file->id,
        'scan_id' => $file->scan_id,
        'path' => $file->path,
        'path_hash' => $file->path_hash,
        'type' => $file->type->value,
        'error' => $file->error,
        'created_at' => time_of($file->created_at),
    ];
}

function analysis(SongAnalysis $analysis): array
{
    return [
        'song_id' => $analysis->song_id,
        'loudness' => $analysis->loudness,
        'true_peak' => $analysis->true_peak,
        'waveform' => $analysis->waveform,
        'created_at' => time_of($analysis->created_at),
        'updated_at' => time_of($analysis->updated_at),
        'song' => $analysis->song->id,
    ];
}

function transcode(Transcode $transcode): array
{
    return [
        'id' => $transcode->id,
        'song_id' => $transcode->song_id,
        'location' => $transcode->location,
        'bit_rate' => $transcode->bit_rate,
        'hash' => $transcode->hash,
        'is_preview' => $transcode->is_preview,
        'file_size' => $transcode->file_size,
        'created_at' => time_of($transcode->created_at),
        'updated_at' => time_of($transcode->updated_at),
        'song' => $transcode->song->id,
    ];
}

function duplicateUpload(DuplicateUpload $upload): array
{
    return [
        'id' => $upload->id,
        'user_id' => $upload->user_id,
        'existing_song_id' => $upload->existing_song_id,
        'file_name' => $upload->file_name,
        'location' => $upload->location,
        'storage' => $upload->storage->value,
        'created_at' => time_of($upload->created_at),
        'updated_at' => time_of($upload->updated_at),
        'existing_song' => $upload->existingSong?->id,
    ];
}
