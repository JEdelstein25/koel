<?php

/**
 * Dumps every in-scope AI tool's JSON schema as laravel/ai's `ObjectSchema::toSchema()` gives it,
 * one JSON file per tool, plus every tool's description in `descriptions.json`, next to this
 * script. Run it from the legacy app:
 *
 *   php artisan tinker --execute="require '<repository>/rust/tests/fixtures/ai_tools/generate.php';"
 *
 * The Rust test in rust/tests/it/ai_tools.rs composes each tool's schema with `ai::php::object_schema`
 * and requires these files byte for byte.
 */

use Illuminate\JsonSchema\JsonSchemaTypeFactory;
use Laravel\Ai\ObjectSchema;

$tools = [
    App\Ai\Tools\FindInLibrary::class,
    App\Ai\Tools\GetAlbumInfo::class,
    App\Ai\Tools\GetArtistInfo::class,
    App\Ai\Tools\GetCurrentSong::class,
    App\Ai\Tools\GetLibraryStats::class,
    App\Ai\Tools\GetListeningStats::class,
    App\Ai\Tools\GetLyrics::class,
    App\Ai\Tools\PlayAlbum::class,
    App\Ai\Tools\PlayArtist::class,
    App\Ai\Tools\PlayFavorites::class,
    App\Ai\Tools\PlayLeastPlayed::class,
    App\Ai\Tools\PlayMostPlayed::class,
    App\Ai\Tools\PlayMostPlayedAlbum::class,
    App\Ai\Tools\PlayMostPlayedArtist::class,
    App\Ai\Tools\PlayRecentlyAdded::class,
    App\Ai\Tools\PlayRecentlyAddedAlbum::class,
    App\Ai\Tools\PlayRecentlyAddedArtist::class,
    App\Ai\Tools\PlayRecentlyPlayed::class,
    App\Ai\Tools\PlaySimilarSongs::class,
    App\Ai\Tools\PlaySongs::class,
    App\Ai\Tools\PlaySongsByGenre::class,
    App\Ai\Tools\PlaySongsByLyrics::class,
    App\Ai\Tools\UpdateAlbumDetails::class,
    App\Ai\Tools\UpdateArtistDetails::class,
    App\Ai\Tools\UpdateSongLyrics::class,
];

app()->instance(App\Ai\AiRequestContext::class, new App\Ai\AiRequestContext(new App\Models\User()));

$dir = __DIR__;

foreach ($tools as $class) {
    /** @var Laravel\Ai\Contracts\Tool $tool */
    $tool = app($class);
    $name = class_basename($class);

    $schema = $tool->schema(new JsonSchemaTypeFactory());

    // `object_schema` in Rust answers `Value::Null` when the tool has no schema, and the test
    // compares the fixture with that value, so dump JSON `null` rather than `{}`.
    $json = filled($schema)
        ? json_encode(
            (new ObjectSchema($schema))->toSchema(),
            JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE,
        )
        : 'null';

    file_put_contents("$dir/$name.json", $json . "\n");
    echo "$name\n";
}

$descriptions = [];

foreach ($tools as $class) {
    /** @var Laravel\Ai\Contracts\Tool $tool */
    $tool = app($class);

    $descriptions[class_basename($class)] = (string) $tool->description();
}

file_put_contents(
    "$dir/descriptions.json",
    json_encode($descriptions, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE) . "\n",
);
echo "descriptions\n";
