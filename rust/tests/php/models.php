<?php

/**
 * The PHP half of the model round trips in tests/models_*.rs. It boots the legacy koel app on
 * the database that DB_* in the environment names, and prints JSON.
 *
 * Usage:
 *   php models.php <legacy-koel-path> write-activity
 *     Writes a row of every playlist, activity, podcast and radio model through Eloquent, as the
 *     legacy app's services do, and prints {"rows": {...}, "checks": {...}}.
 *   php models.php <legacy-koel-path> export '<{"<table>": [<key>, ...]}>'
 *     Prints those rows and what PHP makes of them beyond their columns,
 *     {"rows": {"<table>": [<row>, ...]}, "checks": {...}}.
 *
 * A row is every column of the model as PHP reads it through its casts: a cast value becomes what
 * its toArray() gives, an enum its value, and a date-time ISO 8601 in UTC without an offset, as
 * Rust serializes a `civil::DateTime`. A column without a cast stays as the database driver
 * returns it, except that text in the `Y-m-d H:i:s` form PHP writes is read the same way as a
 * date-time, so a time Rust writes in any other form shows up as a difference.
 */

use App\Enums\EmbeddableType;
use App\Models\Album;
use App\Models\Artist;
use App\Models\DuplicateUpload;
use App\Models\Embed;
use App\Models\Favorite;
use App\Models\Folder;
use App\Models\Genre;
use App\Models\Interaction;
use App\Models\License;
use App\Models\Organization;
use App\Models\Passkey;
use App\Models\Play;
use App\Models\Playlist;
use App\Models\PlaylistCollaborationToken;
use App\Models\PlaylistFolder;
use App\Models\Podcast;
use App\Models\PodcastUserPivot;
use App\Models\QueueState;
use App\Models\RadioStation;
use App\Models\Rating;
use App\Models\Setting;
use App\Models\Song;
use App\Models\SongAnalysis;
use App\Models\Theme;
use App\Models\Transcode;
use App\Models\User;
use Carbon\Carbon;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Contracts\Support\Arrayable;
use Illuminate\Database\Eloquent\Model;
use Illuminate\Support\Facades\Cache;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Str;
use Laravel\Ai\Models\Conversation;
use Laravel\Ai\Models\ConversationMessage;

[, $legacy, $command] = $argv;

require $legacy . '/vendor/autoload.php';
$app = require $legacy . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

// Laravel's exception handler would print an uncaught exception and still exit 0.
set_exception_handler(static function (Throwable $e): never {
    fwrite(STDERR, (string) $e . PHP_EOL);
    exit(1);
});

/** A model for a table that has none in PHP, such as a pivot table. */
function plain_model(string $table): Model
{
    return (new class extends Model {
        protected $guarded = [];
    })->setTable($table);
}

/** @return Model the model PHP reads the table's rows with */
function model_for(string $table): Model
{
    return match ($table) {
        'users' => new User(),
        'organizations' => new Organization(),
        'settings' => new Setting(),
        'passkeys' => new Passkey(),
        'licenses' => new License(),
        'themes' => new Theme(),
        'artists' => new Artist(),
        'albums' => new Album(),
        'songs' => new Song(),
        'genres' => new Genre(),
        'folders' => new Folder(),
        'transcodes' => new Transcode(),
        'song_analyses' => new SongAnalysis(),
        'duplicate_uploads' => new DuplicateUpload(),
        'playlists' => new Playlist(),
        'playlist_folders' => new PlaylistFolder(),
        'playlist_collaboration_tokens' => new PlaylistCollaborationToken(),
        'favorites' => new Favorite(),
        'ratings' => new Rating(),
        'interactions' => new Interaction(),
        'plays' => new Play(),
        'queue_states' => new QueueState(),
        'podcasts' => new Podcast(),
        'podcast_user' => new PodcastUserPivot(),
        'radio_stations' => new RadioStation(),
        'embeds' => new Embed(),
        'agent_conversations' => new Conversation(),
        'agent_conversation_messages' => new ConversationMessage(),
        'encyclopedia_cache' => plain_model('encyclopedia_cache')
            ->setKeyName('key')
            ->setKeyType('string')
            ->setIncrementing(false),
        default => plain_model($table),
    };
}

function read_value(mixed $value): mixed
{
    return match (true) {
        $value instanceof DateTimeInterface => Carbon::instance($value)->utc()->format('Y-m-d\TH:i:s'),
        $value instanceof BackedEnum => $value->value,
        $value instanceof Arrayable => $value->toArray(),
        $value instanceof JsonSerializable => $value->jsonSerialize(),
        is_string($value) && preg_match('/^\d{4}-\d\d-\d\d \d\d:\d\d:\d\d$/', $value) === 1 => Carbon::parse(
            $value,
            'UTC',
        )->utc()->format('Y-m-d\TH:i:s'),
        default => $value,
    };
}

/** @return array<string, mixed> */
function export(string $table, string|int $key): array
{
    $model = model_for($table);
    $row = $model->newQueryWithoutRelationships()->where($model->getKeyName(), $key)->firstOrFail();
    $out = [];

    foreach (array_keys($row->getAttributes()) as $column) {
        $out[$column] = read_value($row->getAttribute($column));
    }

    return $out;
}

/** @param array<string, list<string|int>> $keys */
function exportAll(array $keys): array
{
    $rows = [];

    foreach ($keys as $table => $tableKeys) {
        $rows[$table] = array_map(static fn ($key) => export($table, $key), $tableKeys);
    }

    return $rows;
}

function writeActivity(): array
{
    $admin = User::query()->where('email', 'admin@koel.test')->firstOrFail();
    $user = User::query()->where('email', 'user@koel.test')->firstOrFail();
    $songs = Song::query()->orderBy('id')->pluck('id');
    $album = Album::query()->orderBy('id')->firstOrFail();
    $podcast = Podcast::query()->firstOrFail();

    $playlist = Playlist::query()->create([
        'name' => 'PHP smart playlist — ünïcode/slashes',
        'description' => 'Written by PHP',
        'rules' => [
            [
                'id' => '2a9b8c6d-1e2f-4a3b-8c4d-5e6f7a8b9c0d',
                'rules' => [
                    [
                        'id' => '3b0c9d7e-2f30-4b4c-9d5e-6f708192a3b4',
                        'model' => 'title',
                        'operator' => 'contains',
                        'value' => ['Ünïcode / slash'],
                    ],
                    [
                        'id' => '4c1d0e8f-3041-4c5d-8e6f-7081920a1b2c',
                        'model' => 'length',
                        'operator' => 'isBetween',
                        'value' => [60, '300.5'],
                    ],
                ],
            ],
            [
                'id' => '5d2e1f90-4152-4d6e-9f70-8192a3b4c5d6',
                'rules' => [
                    [
                        'id' => '6e3f20a1-5263-4e7f-8081-92a3b4c5d6e7',
                        'model' => 'interactions.last_played_at',
                        'operator' => 'inLast',
                        'value' => [7],
                    ],
                ],
            ],
        ],
    ]);
    DB::table('playlist_user')->insert([
        'user_id' => $admin->id,
        'playlist_id' => $playlist->id,
        'role' => 'owner',
        'position' => 3,
        'created_at' => now(),
        'updated_at' => now(),
    ]);
    $playlistUser = DB::table('playlist_user')->where('playlist_id', $playlist->id)->value('id');
    DB::table('playlist_song')->insert([
        'playlist_id' => $playlist->id,
        'song_id' => $songs[0],
        'user_id' => $admin->id,
        'position' => 7,
        'created_at' => now(),
        'updated_at' => now(),
    ]);
    $playlistSong = DB::table('playlist_song')->where('playlist_id', $playlist->id)->value('id');

    $parent = PlaylistFolder::query()->create(['name' => 'PHP folder', 'user_id' => $admin->id]);
    $folder = PlaylistFolder::query()->create([
        'name' => 'PHP subfolder',
        'user_id' => $admin->id,
        'parent_id' => $parent->id,
    ]);
    $folder->playlists()->attach($playlist);

    $token = PlaylistCollaborationToken::query()->create(['playlist_id' => $playlist->id, 'token' => 'php-token']);
    $favorite = Favorite::query()->create([
        'user_id' => $user->id,
        'favoriteable_id' => $album->id,
        'favoriteable_type' => 'album',
        'position' => 2,
    ]);
    $rating = Rating::query()->create([
        'user_id' => $user->id,
        'rateable_id' => $podcast->id,
        'rateable_type' => 'podcast',
        'rating' => 4,
    ]);
    $interaction = Interaction::query()->create([
        'user_id' => $admin->id,
        'song_id' => $songs[1],
        'play_count' => 42,
        'last_played_at' => now()->subDay(),
    ]);
    $play = Play::query()->create(['user_id' => $admin->id, 'song_id' => $songs[1], 'played_at' => now()->subHour()]);
    $queue = QueueState::query()->create([
        'user_id' => $user->id,
        'song_ids' => $songs->take(3)->all(),
        'current_song_id' => $songs[2],
        'playback_position' => 93,
        'changed_by' => 'PHP client/1.0',
    ]);
    DB::table('hidden_songs')->insert([
        'user_id' => $user->id,
        'song_id' => $songs[0],
        'created_at' => now(),
        'updated_at' => now(),
    ]);
    $hidden = DB::table('hidden_songs')->where('user_id', $user->id)->value('id');

    $newPodcast = Podcast::query()->create([
        'url' => 'https://php.koel.test/feed.xml',
        'link' => 'https://php.koel.test/',
        'title' => 'PHP podcast',
        'image' => 'https://php.koel.test/cover.jpg',
        'author' => 'PHP',
        'description' => 'Written by PHP',
        'categories' => [['text' => 'Arts', 'sub_category' => ['text' => 'Books', 'sub_category' => null]]],
        'explicit' => false,
        'language' => 'en',
        'metadata' => [
            'locked' => true,
            'guid' => 'php-guid',
            'author' => 'Ünïcode Author',
            'copyright' => null,
            'txts' => [['content' => 'verify=abc', 'purpose' => 'verify']],
            'fundings' => [['url' => 'https://php.koel.test/fund', 'text' => 'Fund us']],
            'type' => 'serial',
            'complete' => false,
        ],
        'added_by' => $admin->id,
        'last_synced_at' => now(),
    ]);
    $newPodcast->subscribers()->attach($user->id, [
        'state' => ['current_episode' => 'episode-1', 'progresses' => ['episode-1' => 125, 'episode-2' => 7]],
    ]);
    $subscription = PodcastUserPivot::query()->where('podcast_id', $newPodcast->id)->value('id');

    $station = RadioStation::query()->create([
        'user_id' => $admin->id,
        'name' => 'PHP radio',
        'url' => 'https://php.koel.test/stream',
        'logo' => null,
        'description' => null,
        'is_public' => false,
        'homepage_url' => 'https://php.koel.test/',
    ]);
    $embed = Embed::query()->create(['user_id' => $admin->id, 'embeddable_type' => EmbeddableType::FAVORITES]);

    Cache::store('encyclopedia')->put('php-artist-info', ['name' => 'Ünïcode', 'bio' => 'a/b'], 3600);
    $cacheKey = DB::table('encyclopedia_cache')->where('key', 'like', '%php-artist-info')->value('key');

    $conversation = Conversation::query()->create([
        'id' => (string) Str::uuid7(),
        'user_id' => $admin->id,
        'title' => 'PHP conversation',
    ]);
    $message = ConversationMessage::query()->create([
        'id' => (string) Str::uuid7(),
        'conversation_id' => $conversation->id,
        'user_id' => $admin->id,
        'agent' => 'App\\Ai\\Agents\\Koel',
        'role' => 'assistant',
        'content' => 'Hello from PHP',
        'attachments' => [],
        'tool_calls' => [['id' => 'call-1', 'name' => 'play', 'arguments' => ['song' => 'x']]],
        'tool_results' => [],
        'usage' => ['prompt_tokens' => 12, 'completion_tokens' => 3],
        'meta' => ['provider' => 'test'],
    ]);

    return [
        'rows' => exportAll([
            'playlists' => [$playlist->id],
            'playlist_user' => [$playlistUser],
            'playlist_song' => [$playlistSong],
            'playlist_folders' => [$parent->id, $folder->id],
            'playlist_collaboration_tokens' => [$token->id],
            'favorites' => [$favorite->id],
            'ratings' => [$rating->id],
            'interactions' => [$interaction->id],
            'plays' => [$play->id],
            'queue_states' => [$queue->id],
            'hidden_songs' => [$hidden],
            'podcasts' => [$newPodcast->id],
            'podcast_user' => [$subscription],
            'radio_stations' => [$station->id],
            'embeds' => [$embed->id],
            'encyclopedia_cache' => [$cacheKey],
            'agent_conversations' => [$conversation->id],
            'agent_conversation_messages' => [$message->id],
        ]),
        'checks' => [
            'folder_playlist' => [$folder->id, $playlist->id],
        ],
    ];
}

/** What PHP makes of the rows Rust wrote, beyond their columns. */
function readChecks(array $keys): array
{
    $checks = [];

    foreach ($keys['favorites'] ?? [] as $id) {
        $checks['favoriteables'][$id] = class_basename(Favorite::query()->findOrFail($id)->favoriteable);
    }
    foreach ($keys['playlists'] ?? [] as $id) {
        $playlist = Playlist::query()->findOrFail($id);
        $checks['playlists'][$id] = [
            'is_smart' => $playlist->is_smart,
            'owner' => $playlist->owner->email,
            'folders' => $playlist->folders->pluck('id')->all(),
            'songs' => $playlist->playables->pluck('id')->all(),
        ];
    }
    foreach ($keys['users'] ?? [] as $id) {
        $checks['roles'][$id] = User::query()->findOrFail($id)->getRoleNames()->all();
    }
    foreach ($keys['songs'] ?? [] as $id) {
        $song = Song::query()->findOrFail($id);
        $checks['songs'][$id] = [
            'album' => $song->album?->name,
            'owner' => $song->owner?->id,
            'podcast' => $song->podcast?->id,
        ];
    }
    foreach ($keys['playlist_collaboration_tokens'] ?? [] as $id) {
        $checks['tokens'][$id] = PlaylistCollaborationToken::query()->findOrFail($id)->expired;
    }

    return $checks;
}

echo json_encode(match ($command) {
    'write-activity' => writeActivity(),
    'export' => (static function () use ($argv): array {
        $keys = json_decode($argv[3], true, flags: JSON_THROW_ON_ERROR);

        return ['rows' => exportAll($keys), 'checks' => readChecks($keys)];
    })(),
}, JSON_THROW_ON_ERROR);
