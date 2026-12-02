<?php

/**
 * The legacy app's side of tests/song_repository.rs, run inside the legacy checkout against the
 * test's database. Reads the seed (user emails and the ids the calls take) as JSON on stdin and
 * prints, for each user and edition, what each public SongRepository method returns, in the
 * shape song_repository.rs builds from the Rust functions: ids in order (sorted where the order is
 * random or unspecified), and the cursors and page fields of paginated calls.
 */

use App\Enums\PlayableType;
use App\Facades\License;
use App\Models\Folder;
use App\Models\Genre;
use App\Models\Organization;
use App\Models\Playlist;
use App\Models\Podcast;
use App\Models\Song;
use App\Models\User;
use App\Repositories\Pagination\CursorStrategy;
use App\Repositories\Pagination\OffsetStrategy;
use App\Repositories\SongRepository;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Contracts\Pagination\CursorPaginator;
use Tests\Fakes\FakePlusLicenseService;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

$seed = json_decode(stream_get_contents(STDIN), true);
$ids = static fn ($songs): array => collect($songs)->pluck('id')->all();
$sorted = static function ($songs) use ($ids): array {
    $all = $ids($songs);
    sort($all);

    return $all;
};
$cursorPage = static fn (CursorPaginator $page): array => [
    'ids' => $ids($page->items()),
    'next' => $page->nextCursor()?->encode(),
    'prev' => $page->previousCursor()?->encode(),
];
$attempt = static function (callable $call) {
    try {
        return $call();
    } catch (Throwable) {
        return 'error';
    }
};
$inPlaylist = static fn ($songs): array => collect($songs)->map(static fn (Song $song) => [
    'id' => $song->id,
    'collaborator' => $song->getAttribute('collaborator_email'),
    'added_at' => $song->getRawOriginal('added_at') === null ? null : (string) $song->getRawOriginal('added_at'),
])->all();

$results = [];

foreach ($seed['emails'] as $email) {
    $user = User::query()->where('email', $email)->firstOrFail();
    // Rust's callers resolve the album, artist and playlist themselves, so the calls here pass
    // models; the signed-in user covers what PHP still resolves.
    auth()->setUser($user);

    foreach (['plus', 'community'] as $edition) {
        License::clearResolvedInstances();
        License::swap(
            $edition === 'plus'
                ? app(FakePlusLicenseService::class)
                : app(App\Services\License\CommunityLicenseService::class),
        );
        $repository = app(SongRepository::class);

        $rock = Genre::query()->findOrFail($seed['genre']);
        $folder = Folder::query()->findOrFail($seed['folder']);
        $playlist = Playlist::query()->findOrFail($seed['playlist']);
        $podcast = Podcast::query()->findOrFail($seed['podcast']);
        $organization = Organization::query()->findOrFail($seed['organization']);
        $song = Song::query()->findOrFail($seed['song']);
        $owner = User::query()->findOrFail($seed['owner']);

        $r = [
            'find_one_by_path' => $repository->findOneByPath($seed['path'])?->id,
            'find_mtime_by_path' => [$repository->findMtimeByPath($seed['path']), $repository->findMtimeByPath('nope')],
            'get_ids_by_owner' => $repository->lazyGetIdsByOwner($owner)->values()->all(),
            'get_many_by_paths' => $sorted($repository->getManyByPaths([...$seed['paths'], 'nope'])),
            'get_labeled_tracks_on_disc' => $sorted($repository->getLabeledTracksOnDisc($song->album, 1)),
            'find_by_any_hash' => $repository->findByAnyHash(['nope', $seed['hash']], $owner)?->id,
            'find_one_by_artist_and_title' => [
                $repository->findOneByArtistAndTitle($seed['artist_name'], $seed['title'], $user)?->id,
                $repository->findOneByArtistAndTitle(null, $seed['title'], $user)?->id,
                $repository->findOneByArtistAndTitle('', null, $user)?->id,
            ],
            'has_locally_stored_songs' => $repository->hasLocallyStoredSongs(),
            'get_recently_added' => $ids($repository->getRecentlyAdded(8, $user)),
            'get_most_played' => [
                $ids($repository->getMostPlayed(8, $user)),
                $ids($repository->getMostPlayed(8, $user, PlayableType::SONG)),
            ],
            'get_least_played' => $sorted($repository->getLeastPlayed(500, $user, PlayableType::SONG)),
            'get_least_played_tail' => array_slice($ids($repository->getLeastPlayed(500, $user)), -3),
            'get_recently_played' => $ids($repository->getRecentlyPlayed(8, $user)),
            'get_for_queue' => [
                $ids($repository->getForQueue(['artist_name'], 'desc', 500, $user)),
                $ids($repository->getForQueue(['track'], 'asc', 10, $user)),
                $ids($repository->getForQueue(['rating', 'created_at'], 'desc', 20, $user)),
            ],
            'get_ordered_by_id' => $ids($repository->getOrderedById(10, 5, $user)),
            'get_favorites' => [
                $ids($repository->getFavorites($user)),
                $ids($repository->getFavorites($user, PlayableType::SONG)),
            ],
            'get_hidden' => $ids($repository->getHidden($user)),
            'get_by_album' => $ids($repository->getByAlbum($song->album, $user)),
            'get_by_artist' => $ids($repository->getByArtist($song->artist, $user)),
            'get_by_standard_playlist' => $inPlaylist($repository->getByPlaylist($playlist, $user)),
            'get_random_in_genre_and_years' => [
                $sorted($repository->getRandomInGenreAndYears(500, $rock, 1990, 2010, $user)),
                $sorted($repository->getRandomInGenreAndYears(500, null, null, null, $user)),
            ],
            'get_random' => $sorted($repository->getRandom(500, $user)),
            'get_ids_of_scanned_songs_owned_by' => collect($repository->getIdsOfScannedSongsOwnedBy($owner))
                ->sort()
                ->values()
                ->all(),
            'get_many' => [
                $ids($repository->getMany($seed['many'], preserveOrder: true, scopedUser: $user)),
                $sorted($repository->getMany($seed['many'], scopedUser: $user)),
            ],
            'count_accessible_by_ids' => $repository->countAccessibleByIds($seed['many'], $user),
            'get_many_in_collaborative_context' => collect($inPlaylist($repository->getManyInCollaborativeContext(
                $playlist,
                $seed['many'],
                $user,
            )))
                ->sortBy('id')
                ->values()
                ->all(),
            'get_one' => array_map(static fn (string $id) => $attempt(static fn () => $repository->getOne(
                $id,
                $user,
            )->id), $seed['many']),
            'find_one' => array_map(static fn (string $id) => $repository->findOne($id, $user)?->id, $seed['many']),
            'get_one_without_relations' => $repository->getOneWithoutRelations($seed['song'])->id,
            'get_one_accessible_without_relations' => array_map(
                static fn (string $id) => $attempt(static fn () => $repository->getOneAccessibleWithoutRelations(
                    $id,
                    $user,
                )->id),
                $seed['many'],
            ),
            'count_songs' => $repository->countSongs($user),
            'get_total_song_length' => round((float) $repository->getTotalSongLength($user), 6),
            'get_by_genre' => [
                $ids($repository->getByGenre($rock, 500, scopedUser: $user)),
                $ids($repository->getByGenre(null, 10, scopedUser: $user, offset: 3)),
                $sorted($repository->getByGenre($rock, 500, random: true, scopedUser: $user)),
                $sorted($repository->getByGenre(null, 500, random: true, scopedUser: $user)),
            ],
            'get_episode_guids_by_podcast' => collect($repository->getEpisodeGuidsByPodcast($podcast))
                ->sort()
                ->values()
                ->all(),
            'get_episodes_by_podcast' => $ids($repository->getEpisodesByPodcast($podcast, $user)),
            'count_episodes_subscribed_by_user' => $repository->countEpisodesSubscribedByUser($user),
            'get_total_song_file_size' => $repository->getTotalSongFileSize($organization),
            'songs_without_file_size' => [
                $repository->countSongsWithoutFileSize(),
                $sorted($repository->lazyGetSongsWithoutFileSize()->all()),
            ],
            'songs_without_preview' => [
                $repository->countSongsWithoutPreview(),
                $sorted($repository->lazyGetSongsWithoutPreview()->all()),
            ],
            'get_newest_episodes_for_user' => $ids($repository->getNewestEpisodesForUser(5, $user)),
            'get_in_folder' => [
                $ids($repository->getInFolder($folder, 500, $user)),
                $ids($repository->getInFolder(null, 500, $user)),
            ],
            'search_by_lyrics' => $sorted($repository->searchByLyrics('zebrafish', 50, $user)),
            'get_similar' => $sorted($repository->getSimilar($song, 500, $user)),
            'get_similar_to_many' => $sorted($repository->getSimilarToMany(
                Song::query()->findMany([$seed['song'], $seed['other_song']]),
                500,
                $user,
            )),
        ];

        foreach ([$folder, null] as $index => $inFolder) {
            $first = $repository->paginateInFolder(null, $inFolder, $user);
            $second = $repository->paginateInFolder($first->nextCursor()?->encode(), $inFolder, $user);
            $back = $repository->paginateInFolder($second->previousCursor()?->encode(), $inFolder, $user);
            $r["paginate_in_folder/$index"] = [$cursorPage($first), $cursorPage($second), $cursorPage($back)];
        }

        foreach ($seed['sorts'] as $columns) {
            foreach (['asc', 'desc'] as $direction) {
                $name = implode(',', $columns) . "/$direction";
                $r["paginate/$name"] = $attempt(static function () use (
                    $repository,
                    $columns,
                    $direction,
                    $user,
                    $cursorPage,
                ) {
                    $offset = static fn (int $page) => $repository->paginate(
                        $columns,
                        $direction,
                        new OffsetStrategy(),
                        $user,
                    );
                    request()->query->set('page', 1);
                    $page1 = $offset(1);
                    request()->query->set('page', 2);
                    $page2 = $offset(2);
                    request()->query->remove('page');

                    $first = $repository->paginate($columns, $direction, new CursorStrategy(null), $user);
                    $second = $repository->paginate(
                        $columns,
                        $direction,
                        new CursorStrategy($first->nextCursor()?->encode()),
                        $user,
                    );
                    $back = $repository->paginate(
                        $columns,
                        $direction,
                        new CursorStrategy($second->previousCursor()?->encode()),
                        $user,
                    );

                    return [
                        'offset' => array_map(static fn ($page) => [
                            'ids' => collect($page->items())->pluck('id')->all(),
                            'page' => $page->currentPage(),
                            'has_more' => $page->hasMorePages(),
                        ], [$page1, $page2]),
                        'cursor' => [$cursorPage($first), $cursorPage($second), $cursorPage($back)],
                    ];
                });
            }
        }

        foreach ([$rock, null] as $index => $genre) {
            $first = $repository->paginateByGenre($genre, ['title'], 'asc', new CursorStrategy(null), $user);
            $second = $repository->paginateByGenre(
                $genre,
                ['title'],
                'asc',
                new CursorStrategy($first->nextCursor()?->encode()),
                $user,
            );
            $r["paginate_by_genre/$index"] = [$cursorPage($first), $cursorPage($second)];
        }

        $results[$email][$edition] = $r;
    }
}

echo json_encode($results, JSON_PRESERVE_ZERO_FRACTION);
