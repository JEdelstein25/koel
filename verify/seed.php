<?php

/**
 * Baseline data for the side-by-side parity check (verify/parity.py).
 *
 * Runs inside the frozen legacy app (KOEL_LEGACY_DIR) against the database its DB_* variables name,
 * after `koel:init` and `koel:scan` of tests/songs. Prints one JSON object on the last line of stdout:
 * the names the corpus uses ({{song.alice_private}}, {{token.admin}}, ...) mapped to IDs and secrets.
 *
 * Extend it when a section needs data the baseline lacks; keep every value fixed so runs are comparable.
 *
 *   php verify/seed.php            seed and print the manifest
 *   PARITY_PLUS=1 php verify/seed.php   also add a Plus license and prime PHP's license cache
 */

use App\Enums\Acl\Role;
use App\Enums\EmbeddableType;
use App\Facades\License as LicenseFacade;
use App\Models\Album;
use App\Models\Artist;
use App\Models\DuplicateUpload;
use App\Models\Embed;
use App\Models\Favorite;
use App\Models\Genre;
use App\Models\Interaction;
use App\Models\License;
use App\Models\Organization;
use App\Models\Playlist;
use App\Models\PlaylistFolder;
use App\Models\Podcast;
use App\Models\QueueState;
use App\Models\RadioStation;
use App\Models\Rating;
use App\Models\Setting;
use App\Models\Song;
use App\Models\Theme;
use App\Models\User;
use App\Repositories\FolderRepository;
use App\Services\Image\ImageStorage;
use App\Services\MediaBrowser;
use App\Services\Subsonic\AuthenticationService;
use App\Services\Transcoding\TranscodeStrategyFactory;
use App\Services\UserService;
use App\Values\EmbedOptions;
use App\Values\License\LicenseStatus;
use App\Values\User\UserPreferences;
use Carbon\Carbon;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Facades\Cache;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Storage;
use Illuminate\Support\Facades\URL;

$legacy = getenv('KOEL_LEGACY_DIR') ?: dirname(__DIR__, 2) . '/koel-legacy';
chdir($legacy);
require $legacy . '/vendor/autoload.php';
$app = require $legacy . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

fake()->seed(20261202);
mt_srand(20261202);

// Every row gets a timestamp at midnight yesterday, so relative times such as "1 day ago" read the same on
// both sides unless a run crosses midnight, and "last 7 days" statistics still include the seeded plays.
Carbon::setTestNow(Carbon::yesterday());

$m = [];
$plus = (bool) getenv('PARITY_PLUS');

// Users. admin is the default admin koel:init creates; its password is in User::FIRST_ADMIN_PASSWORD.
$org = Organization::default();
$otherOrg = Organization::query()->create(['name' => 'Elsewhere', 'slug' => 'elsewhere']);
$admin = User::query()->where('email', User::FIRST_ADMIN_EMAIL)->firstOrFail();

$makeUser = static function (string $name, string $email, Role $role, Organization $organization): User {
    $user = User::factory()->create([
        'name' => $name,
        'email' => $email,
        'password' => 'parity-password',
        'preferences' => [],
        'organization_id' => $organization->id,
    ]);
    $user->syncRoles($role);

    return $user;
};

$users = [
    'admin' => $admin,
    'alice' => $makeUser('Alice Ångström', 'alice@parity.test', Role::USER, $org),
    'bob' => $makeUser('Bob', 'bob@parity.test', Role::MANAGER, $org),
    'carol' => $makeUser('Carol', 'carol@elsewhere.test', Role::ADMIN, $otherOrg),
    'gina' => $makeUser('Gina Guest', 'gina@parity.test', Role::GUEST, $org),
    // dave has favorites (the deletion case of #186); erin has two-factor sign-in on.
    'dave' => $makeUser('Dave', 'dave@parity.test', Role::USER, $org),
    'erin' => $makeUser('Erin', 'erin@parity.test', Role::USER, $org),
];

// erin's TOTP secret and recovery codes are fixed, so the corpus can compute codes (verify/corpus/_auth.py).
$users['erin']->two_factor_secret = 'JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP';
$users['erin']->two_factor_recovery_codes = ['PARI TYRE COVE RY01', 'PARI TYRE COVE RY02'];
$users['erin']->two_factor_confirmed_at = now();
$users['erin']->save();
$m['totp_secret.erin'] = $users['erin']->two_factor_secret;
$m['recovery_code.erin'] = $users['erin']->two_factor_recovery_codes[0];

// pat is a pending invitation from admin, with a known token.
$pat = $org->users()->create([
    'name' => '',
    'email' => 'pat@parity.test',
    'password' => '',
    'invited_by_id' => $admin->id,
    'invitation_token' => 'parity-invitation-token-pat',
    'invited_at' => now(),
]);
$pat->syncRoles(Role::USER);
$m['user.pat'] = $pat->id;
$m['user.pat.public_id'] = $pat->public_id;
$m['user.pat.email'] = $pat->email;
$m['invitation.pat'] = $pat->invitation_token;

$subsonic = app(AuthenticationService::class);

foreach ($users as $key => $user) {
    $m["user.$key"] = $user->id;
    $m["user.$key.public_id"] = $user->public_id;
    $m["user.$key.email"] = $user->email;

    // Known plaintext tokens, so both backends accept the same Authorization header without a login.
    foreach (['token' => ['*'], 'audio' => ['audio']] as $kind => $abilities) {
        $plain = "parity-$kind-$key-" . str_repeat('0', 24);
        $row = $user->tokens()->create([
            'name' => 'Koel',
            'token' => hash('sha256', $plain),
            'abilities' => $abilities,
        ]);
        $m["$kind.$key"] = "{$row->id}|$plain";
    }

    $m["subsonic.$key"] = "parity-subsonic-$key";
    $subsonic->assignApiKey($user, $m["subsonic.$key"]);
}

$m['password.admin'] = User::FIRST_ADMIN_PASSWORD;
$m['password.others'] = 'parity-password';

// Library: the songs koel:scan read from tests/songs (real files, streamable), plus generated rows.
foreach (Song::query()->whereNull('podcast_id')->orderBy('path')->get() as $song) {
    $m['song.file.' . pathinfo($song->path, PATHINFO_FILENAME)] = $song->id;
}

$compilation = Album::query()
    ->whereHas('songs', static fn ($q) => $q->where('path', 'like', '%compilation%'))
    ->first();
if ($compilation) {
    $m['album.compilation'] = $compilation->id;
}

$rock = Genre::query()->firstOrCreate(['name' => 'Rock']);
$jazz = Genre::query()->firstOrCreate(['name' => 'Jazz']);
$m['genre.rock'] = $rock->public_id;
$m['genre.jazz'] = $jazz->public_id;

$makeArtist = static fn (User $owner, string $name) => Artist::factory()->create([
    'user_id' => $owner->id,
    'name' => $name,
]);
$makeAlbum = static fn (Artist $artist, string $name, ?int $year) => Album::factory()->create([
    'user_id' => $artist->user_id,
    'artist_id' => $artist->id,
    'artist_name' => $artist->name,
    'name' => $name,
    'year' => $year,
]);

$lrc = "[00:01.00]First line of the song\n[00:05.50]Second line, with ünïcödé\n[01:02.25]Last line";

$catalog = [
    // key, owner, artist, album, year, track, public, genre, title
    ['sigur',         'admin', 'Sigur Rós',         'Ágætis byrjun',       1999, 1,    true,  $rock, 'Svefn-g-englar'],
    ['sakamoto',      'admin', '坂本龍一',          '音楽図鑑',            1984, 2,    true,  $jazz, 'Tibetan Dance'],
    ['motor',         'admin', 'Motörhead',         'Ace of Spades',       1980, null, true,  null,  'Ace of Spades'],
    ['motor_remorse', 'admin', 'Motörhead',         'No Remorse',          1984, 3,    true,  $rock, 'Killed by Death'],
    ['noyear',        'admin', 'Unknown Year Band', 'Undated',             null, null, true,  null,  'No Year No Track'],
    ['alice_private', 'alice', 'Alice Band',        'Alice Private Album', 2020, 1,    false, $rock, 'Alice Secret'],
    ['alice_public',  'alice', 'Alice Band',        'Alice Private Album', 2020, 2,    true,  $rock, 'Alice Shared'],
    ['bob_public',    'bob',   'Bob Duo',           'Bob Album',           2015, 1,    true,  $jazz, 'Bob Public'],
    ['bob_private',   'bob',   'Bob Duo',           'Bob Album',           2015, 2,    false, $jazz, 'Bob Private'],
    ['carol',         'carol', 'Carol Elsewhere',   'Other Org Album',     2010, 1,    true,  null,  'Carol Elsewhere Song'],
];

$artists = [];
$albums = [];

// Generated songs live under the media path (the files don't exist), so the media browser has nested
// folders: parity/<artist>/<album>. alice's songs are in her uploads folder, which only she can browse.
$mediaPath = rtrim(Setting::get('media_path'), '/');
$m['media_path'] = $mediaPath;
$browser = app(MediaBrowser::class);

foreach ($catalog as [$key, $owner, $artistName, $albumName, $year, $track, $public, $genre, $title]) {
    $artists[$artistName] ??= $makeArtist($users[$owner], $artistName);
    $albums[$albumName] ??= $makeAlbum($artists[$artistName], $albumName, $year);
    $dir = $owner === 'alice' ? '__KOEL_UPLOADS_$' . $users['alice']->id . '__' : "parity/$artistName/$albumName";
    $song = Song::factory()->create([
        'album_id' => $albums[$albumName]->id,
        'owner_id' => $users[$owner]->id,
        'title' => $title,
        'year' => $year,
        'track' => $track,
        'disc' => 1,
        'is_public' => $public,
        'length' => 100 + count($m),
        'lyrics' => $key === 'sigur' ? $lrc : '',
        'path' => "$mediaPath/$dir/$key.mp3",
    ]);
    $browser->maybeCreateFolderStructureForSong($song);
    if ($genre) {
        $song->genres()->attach($genre);
    }
    $m["song.$key"] = $song->id;
    $m["artist.$key"] = $artists[$artistName]->id;
    $m["album.$key"] = $albums[$albumName]->id;
}

// A compilation: the album artist is Various Artists, each song has its own artist.
$various = $makeArtist($admin, Artist::VARIOUS_NAME);
$compilationAlbum = $makeAlbum($various, 'Parity Compilation', 2001);
foreach ([
    ['various_sigur', 'Sigur Rós', 'Hoppípolla', 1],
    ['various_motor', 'Motörhead', 'Overkill',   2],
] as [$key, $artistName, $title, $track]) {
    $song = Song::factory()->create([
        'album_id' => $compilationAlbum->id,
        'album_name' => $compilationAlbum->name,
        'artist_id' => $artists[$artistName]->id,
        'artist_name' => $artistName,
        'owner_id' => $admin->id,
        'title' => $title,
        'year' => 2001,
        'track' => $track,
        'disc' => 1,
        'is_public' => true,
        'length' => 200 + $track,
        'lyrics' => '',
        'path' => "$mediaPath/parity/Various Artists/Parity Compilation/$key.mp3",
    ]);
    $browser->maybeCreateFolderStructureForSong($song);
    $m["song.$key"] = $song->id;
}
$m['album.various'] = $compilationAlbum->id;

// Filler, so song lists span two pages of 50 and a page boundary falls among NULL years and tracks
// (cursor pagination handles NULLs differently on PostgreSQL, where they sort last ascending).
$filler = $makeArtist($admin, 'Filler Ensemble');
$fillerAlbum = $makeAlbum($filler, 'Filler Sessions', null);
for ($n = 1; $n <= 48; ++$n) {
    $song = Song::factory()->create([
        'album_id' => $fillerAlbum->id,
        'owner_id' => $admin->id,
        'title' => sprintf('Filler %02d', $n),
        'year' => $n % 2 ? null : 1990 + ($n % 7),
        'track' => $n % 3 ? $n % 5 : null,
        'disc' => 1 + ($n % 2),
        'is_public' => true,
        'length' => 60 + ($n % 9),
        'lyrics' => '',
        'path' => sprintf('%s/parity/Filler Ensemble/Filler Sessions/filler-%02d.mp3', $mediaPath, $n),
        'created_at' => now()->subMinutes($n % 4),
    ]);
    $browser->maybeCreateFolderStructureForSong($song);
}
$m['album.filler'] = $fillerAlbum->id;
$m['artist.filler'] = $filler->id;

// A folder of 51 songs in carol's organization, so the media browser's song pages turn over for her (#216).
// Users of the default organization see the folder but none of its songs, so the other lists don't change.
$carolLongAlbum = $makeAlbum($artists['Carol Elsewhere'], 'Carol Long Album', 2011);
// No cover, so the artist's album_cover stays the one of her first album (the two would tie on created_at).
$carolLongAlbum->update(['cover' => '']);
for ($n = 1; $n <= 51; ++$n) {
    $song = Song::factory()->create([
        'album_id' => $carolLongAlbum->id,
        'owner_id' => $users['carol']->id,
        'title' => sprintf('Carol Long %02d', $n),
        'year' => 2011,
        'track' => $n,
        'disc' => 1,
        'is_public' => true,
        'length' => 120 + $n,
        'lyrics' => '',
        'path' => sprintf('%s/parity/Carol Elsewhere/Carol Long Album/long-%02d.mp3', $mediaPath, $n),
    ]);
    $browser->maybeCreateFolderStructureForSong($song);
}

foreach ([
    'subdir' => 'subdir',
    'parity' => 'parity',
    'sigur_artist' => 'parity/Sigur Rós',
    'sigur_album' => 'parity/Sigur Rós/Ágætis byrjun',
    'filler_album' => 'parity/Filler Ensemble/Filler Sessions',
    'carol_long' => 'parity/Carol Elsewhere/Carol Long Album',
    'bob_album' => 'parity/Bob Duo/Bob Album',
    'alice_uploads' => '__KOEL_UPLOADS_$' . $users['alice']->id . '__',
] as $key => $path) {
    $m["folder.$key"] = app(FolderRepository::class)->findByPath($path)?->id;
}

// One song added long ago, for the smart playlist rules on created_at.
Song::query()
    ->whereKey($m['song.bob_public'])
    ->update(['created_at' => now()->subYears(2)]);

$m['artist.unknown'] = Artist::query()->where('name', Artist::UNKNOWN_NAME)->value('id');
$m['artist.various'] = $various->id;

// Listening activity of admin.
foreach (['sigur', 'sakamoto'] as $key) {
    Favorite::query()->create([
        'user_id' => $admin->id,
        'favoriteable_type' => 'playable',
        'favoriteable_id' => $m["song.$key"],
    ]);
}
Favorite::query()->create([
    'user_id' => $admin->id,
    'favoriteable_type' => 'album',
    'favoriteable_id' => $m['album.sigur'],
]);
Favorite::query()->create([
    'user_id' => $users['dave']->id,
    'favoriteable_type' => 'playable',
    'favoriteable_id' => $m['song.sigur'],
]);
Rating::query()->create([
    'user_id' => $admin->id,
    'rateable_type' => 'playable',
    'rateable_id' => $m['song.sigur'],
    'rating' => 5,
]);
Rating::query()->create([
    'user_id' => $admin->id,
    'rateable_type' => 'album',
    'rateable_id' => $m['album.motor'],
    'rating' => 3,
]);
foreach (['sigur' => 7, 'motor' => 2, 'bob_public' => 1] as $key => $count) {
    Interaction::query()->create([
        'user_id' => $admin->id,
        'song_id' => $m["song.$key"],
        'play_count' => $count,
        'last_played_at' => now()->subDays($count),
    ]);
}
DB::table('hidden_songs')->insert([
    'user_id' => $admin->id,
    'song_id' => $m['song.noyear'],
    'created_at' => now(),
    'updated_at' => now(),
]);

// Playlists: a folder with a regular playlist, a smart playlist, and a playlist alice shares with admin.
$folder = PlaylistFolder::query()->create(['name' => 'Parity Folder', 'user_id' => $admin->id]);
$m['playlist_folder.admin'] = $folder->id;

$makePlaylist = static function (User $owner, string $name, ?array $rules = null) {
    $playlist = Playlist::query()->create(['name' => $name, 'description' => "$name description", 'rules' => $rules]);
    $playlist->users()->attach($owner, ['role' => 'owner']);

    return $playlist;
};

$regular = $makePlaylist($admin, 'Parity Mix');
$regular->addPlayables(
    Song::query()->whereIn('id', [$m['song.sigur'], $m['song.sakamoto'], $m['song.motor']])->get(),
    $admin,
);
$folder->playlists()->attach($regular);
$m['playlist.regular'] = $regular->id;

$smart = $makePlaylist($admin, 'Parity Smart', [[
    'id' => '9b1e2c3d-0000-4000-8000-000000000001',
    'rules' => [[
        'id' => '9b1e2c3d-0000-4000-8000-000000000002',
        'model' => 'title',
        'operator' => 'contains',
        'value' => ['a'],
    ]],
]]);
$m['playlist.smart'] = $smart->id;

$shared = $makePlaylist($users['alice'], 'Alice Shared Playlist');
$shared->addPlayables(Song::query()->whereIn('id', [$m['song.alice_public']])->get(), $users['alice']);
$shared->users()->attach($admin, ['role' => 'collaborator']);
$m['playlist.alice_shared'] = $shared->id;

// One smart playlist of admin per rule model/operator pair of SmartPlaylistServiceTest, named
// {{playlist.smart.<model>.<operator>}} (verify/corpus/activity.py lists the same keys). Dates are relative to the
// seeded "now" (midnight yesterday): admin last played motor 2 days and sigur 7 days before it.
$smartRules = [
    'title.is' => [['title', 'is', ['Ace of Spades']]],
    'title.is_case' => [['title', 'is', ['ace OF spades']]],
    'title.isNot' => [['title', 'isNot', ['Ace of Spades']]],
    'title.contains' => [['title', 'contains', ['Dance']]],
    'title.notContain' => [['title', 'notContain', ['a']]],
    'title.beginsWith' => [['title', 'beginsWith', ['Bob']]],
    'title.endsWith' => [['title', 'endsWith', ['Spades']]],
    'album.name.is' => [['album.name', 'is', ['Ágætis byrjun']]],
    'artist.name.is' => [['artist.name', 'is', ['sigur rÓs']]],
    'artist.name.beginsWith' => [['artist.name', 'beginsWith', ['MOTÖ']]],
    'genre.is' => [['genre', 'is', ['Rock']]],
    'genre.isNot' => [['genre', 'isNot', ['Rock']]],
    'year.is' => [['year', 'is', [1999]]],
    'year.isNot' => [['year', 'isNot', [1999]]],
    'year.isGreaterThan' => [['year', 'isGreaterThan', [2010]]],
    'year.isLessThan' => [['year', 'isLessThan', [1985]]],
    'year.isBetween' => [['year', 'isBetween', [1980, 2000]]],
    'interactions.play_count.isGreaterThan' => [['interactions.play_count', 'isGreaterThan', [1]]],
    'interactions.last_played_at.inLast' => [['interactions.last_played_at', 'inLast', [3]]],
    'interactions.last_played_at.notInLast' => [['interactions.last_played_at', 'notInLast', [3]]],
    'interactions.last_played_at.is' => [['interactions.last_played_at', 'is', [now()->subDays(2)->format('Y-m-d')]]],
    'length.isGreaterThan' => [['length', 'isGreaterThan', [120]]],
    'length.isBetween' => [['length', 'isBetween', [140, 155]]],
    'created_at.inLast' => [['created_at', 'inLast', [3]]],
    'created_at.notInLast' => [['created_at', 'notInLast', [3]]],
    'created_at.isBetween' => [[
        'created_at',
        'isBetween',
        [
            now()->subDays(1)->format('Y-m-d'),
            now()->format('Y-m-d'),
        ],
    ]],
    // Two groups match either; episodes stay out of every group.
    'groups.or' => [['title', 'is', ['Ace of Spades']], ['artist.name', 'is', ['Bob Duo']]],
    'episodes.excluded' => [['title', 'contains', ['Parity Episode']]],
];
$ruleNumber = 100;
foreach ($smartRules as $key => $groups) {
    $m["playlist.smart.$key"] = $makePlaylist($admin, "Smart $key", array_map(static function (array $rule) use (
        &$ruleNumber,
    ): array {
        [$model, $operator, $value] = $rule;

        return [
            'id' => sprintf('9b1e2c3d-0000-4000-8000-%012d', $ruleNumber++),
            'rules' => [[
                'id' => sprintf('9b1e2c3d-0000-4000-8000-%012d', $ruleNumber++),
                'model' => $model,
                'operator' => $operator,
                'value' => $value,
            ]],
        ];
    }, $groups))->id;
}

// An open collaboration invite to admin's regular playlist, a favorite of bob's (deleting bob is the approved
// difference in activity.py), plays of admin across the statistics periods and around midnight UTC (so the
// two timezones bucket them differently), and a saved equalizer preset.
DB::table('playlist_collaboration_tokens')->insert([
    'playlist_id' => $regular->id,
    'token' => 'parity-collaboration-token',
    'created_at' => now(),
    'updated_at' => now(),
]);
Favorite::query()->create([
    'user_id' => $users['bob']->id,
    'favoriteable_type' => 'playable',
    'favoriteable_id' => $m['song.bob_public'],
]);
// Every song has a different play count in every period, so the top lists have no ties to order at random.
foreach ([
    ['sigur', -1],
    ['sigur', -2],
    ['sigur', -23],
    ['sigur', -24],
    ['motor', -25],
    ['motor', -30],
    ['motor', -31],
    ['sakamoto', -49],
    ['bob_public', -24 * 20],
    ['bob_public', (-24 * 20) - 1],
    ['motor', -24 * 100],
    ['motor', (-24 * 100) - 1],
    ['motor', (-24 * 100) - 2],
    ['sakamoto', -24 * 400],
    ['sakamoto', (-24 * 400) - 1],
] as [$key, $hours]) {
    DB::table('plays')->insert([
        'user_id' => $admin->id,
        'song_id' => $m["song.$key"],
        'played_at' => now()->addHours($hours),
    ]);
}
app(UserService::class)->updatePreferences($admin, static fn (UserPreferences $preferences) => $preferences->set('equalizer_presets', [[
    'id' => 'parity-equalizer-preset',
    'name' => 'Parity Preset',
    'preamp' => 1.5,
    'gains' => [1, 2, 3, 4, 5, -1, -2, -3, -4, -5],
]]));
$m['equalizer_preset.admin'] = 'parity-equalizer-preset';

// Podcasts and radio. Feeds, episodes and streams live on verify/fixture_servers.py's public fixture address (#98).
// Both podcasts were last synced two days ago, so subscribing to the unsubscribed one checks its Last-Modified.
$feeds = 'http://11.0.0.1:8401';
$radio = 'http://11.0.0.1:8402';
$podcast = Podcast::factory()->create([
    'title' => 'Parity Podcast',
    'url' => "$feeds/parity.xml",
    'added_by' => $admin->id,
    'last_synced_at' => now()->subDays(2),
]);
$admin->podcasts()->attach($podcast);
foreach ([1, 2] as $n) {
    $episode = Song::factory()
        ->asEpisode()
        ->create([
            'podcast_id' => $podcast->id,
            'title' => "Parity Episode $n",
            'episode_guid' => "parity-episode-$n",
            // Episode 1's host allows CORS, so koel sends players there; episode 2's doesn't, so koel streams it.
            'path' => $n === 1 ? "$feeds/cors/episode-1.mp3" : "$feeds/episode-2.mp3",
            'created_at' => now()->subDays(3 - $n),
        ]);
    $m["episode.$n"] = $episode->id;
}
$m['podcast.subscribed'] = $podcast->id;
$m['podcast.unsubscribed'] = Podcast::factory()->create([
    'title' => 'Unsubscribed Podcast',
    'url' => "$feeds/other.xml",
    'added_by' => $admin->id,
    'last_synced_at' => now()->subDays(2),
])->id;

$m['radio.admin_public'] = RadioStation::factory()->create([
    'user_id' => $admin->id,
    'name' => 'Parity FM',
    'url' => "$radio/stream",
    'is_public' => true,
])->id;
$m['radio.alice_private'] = RadioStation::factory()->create([
    'user_id' => $users['alice']->id,
    'name' => 'Alice Radio',
    'url' => "$radio/alice",
    'is_public' => false,
])->id;

$m['theme.admin'] = Theme::factory()->create(['user_id' => $admin->id, 'name' => 'Parity Theme'])->id;

// A song embed. The payload route takes encrypted options; the stream ignores options it cannot decrypt, so
// its signed URL uses "default" to keep the path URL-safe. The signature is for APP_URL and has no expiry.
$embed = Embed::query()->create([
    'embeddable_type' => EmbeddableType::PLAYABLE,
    'embeddable_id' => $m['song.file.full'],
    'user_id' => $admin->id,
]);
$m['embed.song'] = $embed->id;
$m['embed.options'] = EmbedOptions::make()->encrypt();
parse_str(
    (string) parse_url(URL::signedRoute('embeds.stream', [
        'embed' => $embed->id,
        'song' => $m['song.file.full'],
        'options' => 'default',
    ]), PHP_URL_QUERY),
    $signed,
);
$m['embed.stream_signature'] = $signed['signature'];

// #44: an embed of each other kind (admin's), one alice made of bob's private song (she can't see it, so its
// payload is a 404), one of a song deleted since, and options naming admin's theme or alice's (Plus shows only the
// owner's own theme), without "/" so they fit in one path segment.
foreach ([
    'album' => [EmbeddableType::ALBUM, $m['album.sigur'], $admin],
    'artist' => [EmbeddableType::ARTIST, $m['artist.sigur'], $admin],
    'playlist' => [EmbeddableType::PLAYLIST, $m['playlist.regular'], $admin],
    'smart' => [EmbeddableType::PLAYLIST, $m['playlist.smart'], $admin],
    'shared_playlist' => [EmbeddableType::PLAYLIST, $m['playlist.alice_shared'], $admin],
    'favorites' => [EmbeddableType::FAVORITES, null, $admin],
    'lost' => [EmbeddableType::PLAYABLE, $m['song.bob_private'], $users['alice']],
    'gone' => [EmbeddableType::PLAYABLE, '01a2366f-0000-7000-8000-000000000000', $admin],
] as $key => [$type, $id, $owner]) {
    $m["embed.$key"] = Embed::query()->create([
        'embeddable_type' => $type,
        'embeddable_id' => $id,
        'user_id' => $owner->id,
    ])->id;
}
$m['theme.alice'] = Theme::factory()->create(['user_id' => $users['alice']->id, 'name' => 'Alice Theme'])->id;
foreach (['theme_options' => $m['theme.admin'], 'foreign_theme_options' => $m['theme.alice']] as $key => $theme) {
    do {
        $m["embed.$key"] = encrypt(['layout' => 'compact', 'theme' => $theme]);
    } while (str_contains($m["embed.$key"], '/'));
}

QueueState::query()->create([
    'user_id' => $admin->id,
    'song_ids' => [$m['song.sigur'], $m['song.motor']],
    'current_song_id' => $m['song.motor'],
    'playback_position' => 42,
]);

// Images for the Subsonic cover art and avatar cases: alice has an avatar and the regular playlist a cover,
// both copies of a scanned album cover (not koel's default cover, which getCoverArt falls back to), and one
// scanned album has no cover at all.
$scannedCover = Album::query()->where('cover', 'like', '%.avif')->orderBy('id')->value('cover');
$m['cover.scanned'] = $scannedCover;
$m['album.scanned_cover'] = Album::query()->where('cover', $scannedCover)->value('id');
$m['album.no_cover'] = Album::query()
    ->where(static fn ($q) => $q->whereNull('cover')->orWhere('cover', ''))
    ->orderBy('id')
    ->value('id');
$imageDisk = Storage::disk(ImageStorage::DISK);
$imageDisk->put('parity-avatar.avif', $imageDisk->get($scannedCover));
$imageDisk->put('parity-playlist-cover.avif', $imageDisk->get($scannedCover));
DB::table('users')->where('id', $users['alice']->id)->update(['avatar' => 'parity-avatar.avif']);
DB::table('playlists')->where('id', $regular->id)->update(['cover' => 'parity-playlist-cover.avif']);

// Duplicate uploads (#116): files to keep or discard, copies of an untagged fixture song in the media path (so a
// kept duplicate's scan makes no cover), and one or two rows per user over them.
$keepFile = $mediaPath . '/parity-duplicate-keep.mp3';
copy($legacy . '/tests/songs/blank.mp3', $keepFile);
$discardFile = $mediaPath . '/parity-duplicate-discard.mp3';
copy($legacy . '/tests/songs/blank.mp3', $discardFile);
$aliceFile = $mediaPath . '/parity-duplicate-alice.mp3';
copy($legacy . '/tests/songs/blank.mp3', $aliceFile);

$m['duplicate_upload.admin'] = DuplicateUpload::factory()
    ->for($users['admin'])
    ->create([
        'existing_song_id' => $m['song.sigur'],
        'location' => $keepFile,
    ])
    ->id;
$m['duplicate_upload.admin_discard'] = DuplicateUpload::factory()
    ->for($users['admin'])
    ->create([
        'existing_song_id' => $m['song.motor'],
        'location' => $discardFile,
        'file_name' => 'parity-duplicate-named.mp3',
    ])
    ->id;
$m['duplicate_upload.alice'] = DuplicateUpload::factory()
    ->for($users['alice'])
    ->create([
        'existing_song_id' => $m['song.sakamoto'],
        'location' => $aliceFile,
    ])
    ->id;

if ($plus) {
    // The hash is the one LicenseService gives the key, so when Rust validates the license against
    // parity.py's fake license API (fake_license_api()), it updates this row instead of adding one.
    $license = License::factory()->create([
        'key' => 'parity-plus-license',
        'hash' => sha1('parity-plus-license' . config('app.key')),
    ]);
    Cache::forever('license_status', LicenseStatus::valid($license));
    $m['license'] = 'plus';
    // What the fake license API answers, so the validation writes back what the row holds.
    $m['license.instance'] = $license->instance->toArray();
    $m['license.meta'] = $license->meta->toArray();
    $m['license.created_at'] = $license->created_at->format('Y-m-d H:i:s');
}

$m['license'] ??= 'community';
$m['plus.check'] = LicenseFacade::isPlus();

// Section #5 (#33): embed options with preview mode (Plus keeps it; Community reads them as the defaults), with no
// "/" so they fit in one path segment, and a 30-second preview of full.mp3 in ARTIFACTS_PATH, which the embed
// stream serves for them. The array is what EmbedOptions::encrypt() keeps (non-defaults only); EmbedOptions itself
// would drop preview here, where the license still reads as Community (see plus.check).
do {
    $m['embed.preview_options'] = encrypt(['preview' => true]);
} while (str_contains($m['embed.preview_options'], '/'));
$fullSong = Song::query()->findOrFail($m['song.file.full']);
TranscodeStrategyFactory::make($fullSong->storage)->getPreviewLocation($fullSong);

$m = array_filter($m, static fn ($value) => $value !== null);

echo json_encode($m, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES), "\n";
