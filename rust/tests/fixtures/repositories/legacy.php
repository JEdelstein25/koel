<?php

/**
 * The legacy app's side of tests/repositories.rs, run inside the legacy checkout against the
 * test's database. Reads the seed's names on stdin and prints what PHP's repositories return, in
 * the shape repositories.rs builds from the Rust functions.
 */

use App\Enums\ScanResultType;
use App\Facades\License;
use App\Models\Folder;
use App\Models\Genre;
use App\Models\Playlist;
use App\Models\User;
use App\Repositories\AlbumRepository;
use App\Repositories\ArtistRepository;
use App\Repositories\DuplicateUploadRepository;
use App\Repositories\FolderRepository;
use App\Repositories\GenreRepository;
use App\Repositories\OrganizationRepository;
use App\Repositories\Pagination\CursorStrategy;
use App\Repositories\Pagination\OffsetStrategy;
use App\Repositories\PlaylistFolderRepository;
use App\Repositories\PlaylistRepository;
use App\Repositories\PlayRepository;
use App\Repositories\PodcastRepository;
use App\Repositories\RadioStationRepository;
use App\Repositories\ScannedFileRepository;
use App\Repositories\SettingRepository;
use App\Repositories\SongRepository;
use App\Repositories\ThemeRepository;
use App\Repositories\TranscodeRepository;
use App\Repositories\UserRepository;
use App\Values\User\SsoUser;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Contracts\Pagination\CursorPaginator;
use Illuminate\Database\Eloquent\ModelNotFoundException;
use Illuminate\Support\Carbon;
use Tests\Fakes\FakePlusLicenseService;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

$seed = json_decode(stream_get_contents(STDIN), true);

$ids = static fn(iterable $rows): array => collect($rows)
    ->map(static fn($row) => (string) $row->id)
    ->values()
    ->all();
$sorted = static function (array $values): array {
    sort($values, SORT_STRING);

    return $values;
};
$pairs = static fn(array $map): array => array_map(null, array_map('strval', array_keys($map)), array_values($map));
$orNull = static function (callable $fn) {
    try {
        return $fn();
    } catch (ModelNotFoundException) {
        return null;
    }
};
$at = static fn(string $time): Carbon => Carbon::parse($time, 'UTC');
// SsoUser's constructor is private.
$ssoUser = Closure::bind(
    static fn(string $id, string $email): SsoUser => new SsoUser('Google', $id, $email, 'Someone', null),
    null,
    SsoUser::class,
);
$email = static fn(?User $user): ?string => $user?->email;
$lazyPaths = static fn(iterable $files): array => collect($files)
    ->map(static fn($file) => $file->path)
    ->sort()
    ->values()
    ->all();
$lazyIds = static fn(iterable $rows): array => collect($rows)
    ->map(static fn($row) => (string) $row->id)
    ->sort()
    ->values()
    ->all();

$attempt = static function (callable $call) {
    try {
        return $call();
    } catch (Throwable) {
        return 'error';
    }
};
$cursorPage = static fn(CursorPaginator $page): array => [
    'ids' => collect($page->items())->pluck('id')->all(),
    'next' => $page->nextCursor()?->encode(),
    'prev' => $page->previousCursor()?->encode(),
];
// Offset pages 1 and 2, then cursor pages: the first, the next, and back.
$pages = static function (callable $paginate) use ($cursorPage): array {
    $offset = [];
    foreach ([1, 2] as $page) {
        request()->query->set('page', $page);
        $result = $paginate(new OffsetStrategy());
        $offset[] = [
            'ids' => collect($result->items())->pluck('id')->all(),
            'page' => $result->currentPage(),
            'has_more' => $result->hasMorePages(),
        ];
    }
    request()->query->remove('page');

    $first = $paginate(new CursorStrategy(null));
    $second = $paginate(new CursorStrategy($first->nextCursor()?->encode()));
    $back = $paginate(new CursorStrategy($second->previousCursor()?->encode()));

    return ['offset' => $offset, 'cursor' => [$cursorPage($first), $cursorPage($second), $cursorPage($back)]];
};

$albums = app(AlbumRepository::class);
$songRepository = app(SongRepository::class);
$artists = app(ArtistRepository::class);
$folders = app(FolderRepository::class);
$genres = app(GenreRepository::class);
$plays = app(PlayRepository::class);
$playlists = app(PlaylistRepository::class);
$podcasts = app(PodcastRepository::class);
$stations = app(RadioStationRepository::class);
$users = app(UserRepository::class);

$owner = User::query()->findOrFail($seed['users']['owner']);
$firstAdmin = $users->getOrCreateFirstAdmin();
$songs = $seed['songs'];
$music = Folder::query()->findOrFail($seed['folders']['music']);
$floyd = Folder::query()->findOrFail($seed['folders']['floyd']);
$mix = Playlist::query()->findOrFail($seed['playlists']['mix']);
$rock = Genre::query()->findOrFail($seed['genres']['rock']);

$settings = app(SettingRepository::class)->getInstallWideAsKeyValueArray();
ksort($settings);

$playViews = [];
foreach (['owner', 'peer'] as $name) {
    $user = User::query()->findOrFail($seed['users'][$name]);
    $since = $at('2026-11-01 00:00:00');
    $summary = static fn($s): array => [$s->plays, $s->listeningTime, $s->songCount, $s->artistCount];
    $hourly = static fn(array $hours): array => array_map(
        static fn(string $hour, array $row): array => [$hour, $row['plays'], $row['listening_time']],
        array_keys($hours),
        array_values($hours),
    );
    $topArtists = $plays->getTopArtistIds($user, null);
    $playedHours = $plays->getPlayedHours($user);
    sort($playedHours);

    $playViews[$name] = [
        'summary' => $summary($plays->getSummary($user, null)),
        'summary_between' => $summary($plays->getSummary($user, $since, $at('2026-11-03 00:00:00'))),
        'top_songs' => $pairs($plays->getTopSongIds($user, null)),
        'top_songs_since' => $pairs($plays->getTopSongIds($user, $since)),
        'top_artists' => $pairs($topArtists),
        'top_albums' => $pairs($plays->getTopAlbumIds($user, null)),
        'covers' => $pairs($plays->getMostListenedAlbumCovers(
            $user,
            null,
            array_map('strval', array_keys($topArtists)),
        )),
        'top_genres' => array_map(
            static fn(array $genre): array => [$genre['id'], $genre['name'], $genre['listening_time']],
            $plays->getTopGenres($user, null),
        ),
        'hourly' => $hourly($plays->getHourlyListening($user, null)),
        'hourly_since' => $hourly($plays->getHourlyListening($user, $since)),
        'played_hours' => $playedHours,
        'songs_first_played' => $plays->countSongsFirstPlayedSince($user, $at('2026-11-01 00:00:00')),
        'artists_first_played' => $plays->countArtistsFirstPlayedSince($user, $at('2026-11-01 00:00:00')),
    ];
}

$uploads = app(DuplicateUploadRepository::class)
    ->getAllForUser($owner)
    ->map(static fn($upload): array => [(string) $upload->id, $upload->existingSong?->id])
    ->sortBy(static fn(array $row): string => json_encode($row))
    ->values()
    ->all();

$positions = $playlists->getPlayablePositionsInPlaylist($mix, [
    $songs['alpha'],
    $songs['bravo'],
    $songs['charlie'],
])->all();
ksort($positions);

$scannedFiles = app(ScannedFileRepository::class);
$themes = app(ThemeRepository::class);
$duplicateUploads = app(DuplicateUploadRepository::class);

$views = [];
$views['global'] = [
    'settings' => $settings,
    'organizations' => [
        app(OrganizationRepository::class)->getDefault()->id,
        app(OrganizationRepository::class)->getRequestedOrganization()->id,
    ],
    'playlist_folders' => $sorted($ids(app(PlaylistFolderRepository::class)->getAllOwnedBy($owner))),
    'transcodes' => $sorted($ids(app(TranscodeRepository::class)->findBySongIds([$songs['alpha'], $songs['bravo']]))),
    'themes' => $ids($themes->getAllByUser($owner)),
    'theme_of_owner' => $themes->findUserThemeById($seed['themes'][0], $owner)?->id,
    'theme_of_other' => $themes->findUserThemeById($seed['themes'][2], $owner)?->id,
    'duplicate_uploads' => $uploads,
    'upload_exists' => [
        $duplicateUploads->existsAtLocation('s3://repositories/2.mp3'),
        $duplicateUploads->existsAtLocation('s3://repositories/9.mp3'),
    ],
    'stale_uploads' => $sorted($ids($duplicateUploads->getStaleUploads(7))),
    'scanned' => $lazyPaths($scannedFiles->lazyGetByScanId('scan-new')),
    'scanned_errors' => $lazyPaths($scannedFiles->lazyGetByScanId('scan-new', ScanResultType::ERROR)),
    'unskipped' => collect($scannedFiles->lazyGetUnskippedPathsByScanId('scan-new'))->sort()->values()->all(),
    'inactive_scans' => $sorted($scannedFiles->getIdsOfScansInactiveSince($at('2026-11-15 00:00:00'))),
    'first_admin' => $firstAdmin->email,
    'oldest_admin_other_than_owner' => $email($users->findOldestAdminOtherThan($owner)),
    'oldest_admin_other_than_first' => $email($users->findOldestAdminOtherThan($firstAdmin)),
    'by_email' => $email($users->findOneByEmail($owner->email)),
    'by_email_elsewhere' => $email($users->findOneByEmailInOrganization(
        $owner->email,
        App\Models\Organization::query()->findOrFail($seed['organizations']['elsewhere']),
    )),
    'by_email_in_organization' => $email($users->findOneByEmailInOrganization($owner->email, $owner->organization)),
    'in_organization' => $sorted($users->getAllInOrganization($owner->organization)->pluck('email')->all()),
    'by_subsonic_hash' => $email($users->findOneBySubsonicApiKeyHash('repositories-hash')),
    'by_sso' => $email($users->findOneBySso($ssoUser('g-1', 'nobody@repositories.test'))),
    'by_sso_email' => $email($users->findOneBySso($ssoUser('g-2', $seed['emails']['peer']))),
    'locked' => $users->getOneLockedForUpdate($owner->id)->email,
    'by_public_id' => $users->getOneByPublicId($owner->public_id)->email,
    'root_folders' => $sorted($ids($folders->getSubfolders(null, $owner))),
    'subfolders' => $ids($folders->getSubfolders($music, $owner)),
    'folder_by_path' => $folders->findByPath('/repo-music/rock/')?->id,
    'folder_by_public_id' => $folders->findOneByPublicId($seed['folders']['jazz'])?->id,
    'ancestors' => $ids($folders->getAncestors($floyd)),
    'descendants' => $sorted($folders->getIdsIncludingDescendants([$seed['folders']['music']])),
    'folders_by_paths' => $sorted($ids($folders->getByPaths(
        [$seed['folders']['owner_uploads_path'], $seed['folders']['peer_uploads_path'], 'repo-music/jazz'],
        $owner,
    ))),
    'folders_by_ids' => $sorted($ids($folders->getByPublicIds(
        [$seed['folders']['owner_uploads'], $seed['folders']['peer_uploads'], $seed['folders']['rock']],
        $owner,
    ))),
    'genre_by_name' => $genres->searchByName('po Ja')?->public_id,
    'plays' => $playViews,
    'positions' => $positions,
    'podcast_by_url' => $podcasts->findOneByUrl($seed['podcasts']['one_url'])?->id,
    'album_by_name' => $albums->findOneByArtistAndNameIgnoringCase($seed['artists']['a'], 'repo album a1')?->id,
    'album_by_name_excluded' => $albums->findOneByArtistAndNameIgnoringCase(
        $seed['artists']['a'],
        'REPO ALBUM A1',
        App\Models\Album::query()->findOrFail($seed['albums']['a1']),
    )?->id,
    'albums_incomplete' => $lazyIds($albums->lazyGetWithIncompleteMbids()),
    'albums_incomplete_count' => $albums->countWithIncompleteMbids(),
    'albums_without_small_cover' => $lazyIds($albums->lazyGetWithoutSmallCover()),
    'albums_without_small_cover_count' => $albums->countWithoutSmallCover(),
    'albums_used_by_others' => $sorted($ids($albums->getOwnedByUserButUsedByOthers($owner))),
    'artist_by_name' => $artists->findOneByNameIgnoringCase(
        'repo artist a',
        $owner->id,
        App\Models\Artist::query()->findOrFail($seed['artists']['p']),
    )?->id,
    'artist_by_name_excluded' => $artists->findOneByNameIgnoringCase(
        'repo artist a',
        null,
        App\Models\Artist::query()->findOrFail($seed['artists']['a']),
    )?->id,
    'artists_used_by_others' => $sorted($ids($artists->getOwnedByUserButUsedByOthers($owner))),
    'artists_used_by_others_of_peer' => $sorted($ids($artists->getOwnedByUserButUsedByOthers(User::query()->findOrFail(
        $seed['users']['peer'],
    )))),
    'artists_without_mbid' => $lazyIds($artists->lazyGetWithoutMbid()),
    'artists_without_mbid_count' => $artists->countWithoutMbid(),
    'rock_genre_id' => $rock->public_id,
];

foreach (['owner', 'peer', 'loner', 'outsider'] as $name) {
    $user = User::query()->findOrFail($seed['users'][$name]);

    foreach (['plus', 'community'] as $edition) {
        License::clearResolvedInstances();
        License::swap(app(
            $edition === 'plus' ? FakePlusLicenseService::class : App\Services\License\CommunityLicenseService::class,
        ));

        $summary = static fn($s): array => [$s->publicId, $s->name, $s->songCount, $s->length];
        $albumCounts = $genres->getAlbumCountsByGenre($user);
        ksort($albumCounts, SORT_STRING);
        $a = $seed['albums'];
        $r = $seed['artists'];
        $st = $seed['stations'];
        $p = $seed['podcasts'];

        $paged = [];
        foreach ([
            ['name',        'asc'],
            ['year',        'desc'],
            ['artist_name', 'asc'],
            ['favorite',    'desc'],
            ['length',      'asc'],
            ['rating',      'desc'],
        ] as [$column, $direction]) {
            $paged["albums/$column/$direction"] = $attempt(static fn() => $pages(
                static fn($strategy) => $albums->paginate($column, $direction, $strategy, false, $user),
            ));
        }
        $paged['albums/favorites'] = $attempt(static fn() => $pages(
            static fn($strategy) => $albums->paginate('name', 'asc', $strategy, true, $user),
        ));
        foreach ([
            ['name',       'asc'],
            ['created_at', 'desc'],
            ['favorite',   'desc'],
            ['rating',     'desc'],
        ] as [$column, $direction]) {
            $paged["artists/$column/$direction"] = $attempt(static fn() => $pages(
                static fn($strategy) => $artists->paginate($column, $direction, $strategy, false, $user),
            ));
        }
        $f = $seed['folders'];
        $under = static fn(array $paths, bool $random = false): array => $ids($songRepository->getUnderPaths(
            $paths,
            500,
            $random,
            $user,
        ));

        $views["$name/$edition"] = [
            'paginated' => $paged,
            'under_rock' => $under(['/repo-music/rock/']),
            'under_root' => $under(['repo-music', null]),
            'under_uploads' => $under([$f['owner_uploads_path'], $f['peer_uploads_path'], 'repo-music/jazz']),
            'under_random' => $sorted($under(['repo-music'], true)),
            'under_nothing' => $under([]),
            'genre_summaries' => $genres->getAllSummaries($user)->map($summary)->all(),
            'genre_album_counts' => $albumCounts,
            'rock_summary' => $summary($genres->getSummaryForGenre($rock, $user)),
            'no_genre_summary' => $summary($genres->getSummaryForNoGenre($user)),
            'playlists' => $sorted($ids($playlists->getAllAccessibleByUser($user))),
            'playlist_by_name' => $playlists->searchAccessibleByName('po Mi', $user)?->id,
            'podcast' => $orNull(static function () use ($podcasts, $p, $user): array {
                $podcast = $podcasts->getOne($p['two'], $user);

                return [$podcast->id, (bool) $podcast->favorite, $podcast->subscribers->isNotEmpty()];
            }),
            'podcasts_subscribed' => $sorted($ids($podcasts->getAllSubscribedByUser(false, $user))),
            'podcasts_favorite' => $sorted($ids($podcasts->getAllSubscribedByUser(true, $user))),
            'podcasts_count' => $podcasts->countSubscribedByUser($user),
            'podcasts_recent' => $ids($podcasts->getRecentlySubscribedByUser(1, $user)),
            'podcasts_many' => $ids($podcasts->getMany([$p['two'], $p['one']], true, $user)),
            'stations_many' => $ids($stations->getMany([$st['r4'], $st['r3'], $st['r2'], $st['r1']], true, $user)),
            'stations' => $sorted($ids($stations->getAllForUser($user))),
            'stations_count' => $stations->countAccessibleByUser($user),
            'stations_recent' => $ids($stations->getRecentlyAddedForUser(2, $user)),
            'station' => $orNull(static function () use ($stations, $st, $user): array {
                $station = $stations->findOneWithUserContext($st['r2'], $user);

                return [$station->id, (bool) $station->favorite];
            }),
            'album_accessible' => $albums->isAccessibleByUser(App\Models\Album::query()->findOrFail($a['p1']), $user),
            'albums_accessible_count' => $albums->countAccessibleByUser($user),
            'album' => $orNull(static function () use ($albums, $a, $user): array {
                $album = $albums->getOne($a['p1'], $user);

                return [$album->id, (bool) $album->favorite, (int) $album->rating, (float) $album->length];
            }),
            'album_found' => $albums->findOne($a['a1'], $user)?->id,
            'albums_recent' => $ids($albums->getRecentlyAdded(3, 1, $user)),
            'albums_most_played' => $ids($albums->getMostPlayed(6, 0, $user)),
            'albums_recently_played' => $ids($albums->getRecentlyPlayed(6, 0, $user)),
            'albums_by_years' => $ids($albums->getByYearRange(2005, 1999, 4, 0, $user)),
            'albums_by_genre' => $ids($albums->getByGenre('Repo Rock', 10, 0, $user)),
            'albums_highest_rated' => $ids($albums->getHighestRated(10, 0, $user)),
            'albums_many' => $ids($albums->getMany([$a['x1'], $a['hits'], $a['a1'], $a['p1']], true, $user)),
            'albums_by_artist' => $ids($albums->getByArtist(App\Models\Artist::query()->findOrFail($r['a']), $user)),
            'albums_favorite' => $ids($albums->getFavorites(null, 0, $user)),
            'albums_favorite_page' => $ids($albums->getFavorites(1, 1, $user)),
            'albums_random' => $sorted($ids($albums->getRandom(500, $user))),
            'albums_ordered' => $ids($albums->getOrdered('year', 'desc', 4, 1, $user)),
            'artist_accessible' => $artists->isAccessibleByUser(App\Models\Artist::query()->findOrFail($r['p']), $user),
            'artists_accessible_count' => $artists->countAccessibleByUser($user),
            'artist' => $orNull(static function () use ($artists, $r, $user): array {
                $artist = $artists->getOne($r['a'], $user);

                return [$artist->id, (bool) $artist->favorite, $artist->getRawOriginal('album_cover')];
            }),
            'artist_found' => $artists->findOne($r['p'], $user)?->id,
            'artists_recent' => $ids($artists->getRecentlyAdded(3, $user)),
            'artists_most_played' => $ids($artists->getMostPlayed(6, $user)),
            'artists_random' => $sorted($ids($artists->getRandom(500, $user))),
            'artists_many' => $ids($artists->getMany([$r['x'], $r['p'], $r['a']], true, $user)),
            'artists_favorite' => $ids($artists->getFavorites(null, 0, $user)),
            'artists_all' => $artists
                ->getAll($user)
                ->map(static fn($artist): array => [
                    $artist->id,
                    (bool) $artist->getRawOriginal('has_album_cover'),
                    (int) $artist->albums_count,
                ])
                ->all(),
            'artists_ordered' => $ids($artists->getOrdered('name', 'desc', 3, 1, $user)),
        ];
    }
}

echo json_encode($views, JSON_PRESERVE_ZERO_FRACTION);
