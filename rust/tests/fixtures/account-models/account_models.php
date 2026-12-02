<?php

/**
 * The PHP side of rust/tests/account_models.rs. It migrates and seeds the SQLite database that
 * DB_DATABASE names (with APP_KEY from php-final/fixture.env), then:
 *
 *   php account_models.php <legacy-koel-path> generate   writes the account models through the
 *       legacy app's Eloquent models and prints {"rows": the raw rows, "views": what PHP reads}.
 *       Its output is php-rows.json.
 *   php account_models.php <legacy-koel-path> read       inserts the raw rows on stdin, written by
 *       Rust, and prints {"views": what PHP reads from them}.
 *
 * A view is each model's values as PHP's casts return them; the Rust test computes the same view
 * from its models.
 */

use App\Enums\Acl\Role;
use App\Models\Audit;
use App\Models\License;
use App\Models\Organization;
use App\Models\Passkey;
use App\Models\PersonalAccessToken;
use App\Models\Setting;
use App\Models\Theme;
use App\Models\User;
use App\Values\License\LicenseInstance;
use App\Values\License\LicenseMeta;
use App\Values\Theme\ThemeProperties;
use App\Values\User\UserPreferences;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Carbon;
use Illuminate\Support\Facades\Artisan;
use Illuminate\Support\Facades\DB;
use Illuminate\Support\Facades\Hash;

[, $legacy, $mode] = $argv;

require $legacy . '/vendor/autoload.php';
$app = require $legacy . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

set_exception_handler(static function (Throwable $e): never {
    fwrite(STDERR, (string) $e . PHP_EOL);
    exit(1);
});

Artisan::call('migrate', ['--force' => true, '--seed' => true]);

const PASSWORD = 'secret-password';

/** The tables the test compares, in an order that satisfies their foreign keys. */
const TABLES = [
    'organizations',
    'users',
    'model_has_roles',
    'model_has_permissions',
    'settings',
    'personal_access_tokens',
    'passkeys',
    'licenses',
    'themes',
    'audits',
    'password_resets',
];

function time_or_null(?Carbon $time): ?string
{
    return $time?->format('Y-m-d H:i:s');
}

/** The rows the test wrote: every row except the seeded ones. */
function raw_rows(): array
{
    $rows = [];

    foreach (TABLES as $table) {
        $query = DB::table($table);
        match ($table) {
            'organizations' => $query->where('slug', '!=', Organization::DEFAULT_SLUG)->orderBy('id'),
            'settings' => $query->where('key', '!=', 'media_path')->orderBy('id'),
            'model_has_roles' => $query->orderBy('model_id')->orderBy('role_id'),
            'model_has_permissions' => $query->orderBy('model_id')->orderBy('permission_id'),
            'password_resets' => $query->orderBy('email'),
            default => $query->orderBy('id'),
        };
        $rows[$table] = $query->get()->map(static fn (object $row): array => (array) $row)->all();
    }

    return $rows;
}

function insert_rows(array $rows): void
{
    foreach (TABLES as $table) {
        foreach ($rows[$table] ?? [] as $row) {
            if ($table === 'organizations') {
                $row['owner_id'] = null;
            }

            DB::table($table)->insert($row);
        }
    }

    foreach ($rows['organizations'] ?? [] as $row) {
        DB::table('organizations')->where('id', $row['id'])->update(['owner_id' => $row['owner_id']]);
    }
}

function views(): array
{
    return [
        'organizations' => Organization::query()
            ->where('slug', '!=', Organization::DEFAULT_SLUG)
            ->orderBy('id')
            ->get()
            ->map(static fn (Organization $organization): array => [
                'id' => $organization->id,
                'name' => $organization->name,
                'slug' => $organization->slug,
                'owner_id' => $organization->owner_id,
                'created_at' => time_or_null($organization->created_at),
                'updated_at' => time_or_null($organization->updated_at),
            ])
            ->all(),
        'users' => User::query()
            ->orderBy('id')
            ->get()
            ->map(static fn (User $user): array => [
                'id' => $user->id,
                'organization_id' => $user->organization_id,
                'public_id' => $user->public_id,
                'name' => $user->name,
                'email' => $user->email,
                'password_matches' => $user->password ? Hash::check(PASSWORD, $user->password) : null,
                'preferences' => $user->preferences->toArray(),
                'role' => $user->role->value,
                'is_admin' => $user->hasRole(Role::ADMIN),
                'can_manage_users' => $user->hasPermissionTo('manage users'),
                'invitation_token' => $user->invitation_token,
                'invited_at' => time_or_null($user->invited_at ? Carbon::parse($user->invited_at) : null),
                'invited_by_id' => $user->invited_by_id,
                'avatar' => $user->getRawOriginal('avatar'),
                'sso_provider' => $user->sso_provider,
                'sso_id' => $user->sso_id,
                'subsonic_api_key' => $user->subsonic_api_key,
                'subsonic_api_key_hash' => $user->subsonic_api_key_hash,
                'two_factor_secret' => $user->two_factor_secret,
                'two_factor_recovery_codes' => $user->two_factor_recovery_codes,
                'two_factor_confirmed_at' => time_or_null($user->two_factor_confirmed_at),
                'deletion_requested_at' => time_or_null($user->deletion_requested_at),
                'created_at' => time_or_null($user->created_at),
                'updated_at' => time_or_null($user->updated_at),
            ])
            ->all(),
        'settings' => Setting::query()
            ->where('key', '!=', 'media_path')
            ->orderBy('id')
            ->get()
            ->map(static fn (Setting $setting): array => [
                'id' => $setting->id,
                'organization_id' => $setting->organization_id,
                'key' => $setting->key,
                'value' => Setting::get(
                    $setting->key,
                    $setting->organization_id ? Organization::query()->find($setting->organization_id) : null,
                ),
            ])
            ->all(),
        'personal_access_tokens' => PersonalAccessToken::query()
            ->orderBy('id')
            ->get()
            ->map(static fn (PersonalAccessToken $token): array => [
                'id' => $token->id,
                'tokenable_type' => $token->tokenable_type,
                'tokenable_id' => $token->tokenable_id,
                'name' => $token->name,
                'token' => $token->token,
                'abilities' => $token->abilities,
                'can_write' => $token->can('write'),
                'last_used_at' => time_or_null($token->last_used_at),
                'expires_at' => time_or_null($token->expires_at),
                'created_at' => time_or_null($token->created_at),
            ])
            ->all(),
        'passkeys' => Passkey::query()
            ->orderBy('id')
            ->get()
            ->map(static fn (Passkey $passkey): array => [
                'id' => $passkey->id,
                'user_id' => $passkey->user_id,
                'name' => $passkey->name,
                'credential_id' => $passkey->credential_id,
                'credential' => $passkey->credential,
                'last_used_at' => time_or_null($passkey->last_used_at),
                'created_at' => time_or_null($passkey->created_at),
            ])
            ->all(),
        'licenses' => License::query()
            ->orderBy('id')
            ->get()
            ->map(static fn (License $license): array => [
                'id' => $license->id,
                'key' => $license->key,
                'hash' => $license->hash,
                'instance' => $license->instance?->toArray(),
                'meta' => $license->meta?->toArray(),
                'expires_at' => time_or_null($license->expires_at),
                'created_at' => time_or_null($license->created_at),
            ])
            ->all(),
        'themes' => Theme::query()
            ->orderBy('id')
            ->get()
            ->map(static fn (Theme $theme): array => [
                'id' => $theme->id,
                'user_id' => $theme->user_id,
                'name' => $theme->name,
                'thumbnail' => $theme->thumbnail,
                'properties' => [
                    'fg_color' => $theme->properties->fgColor,
                    'bg_color' => $theme->properties->bgColor,
                    'bg_image' => $theme->properties->bgImage,
                    'highlight_color' => $theme->properties->highlightColor,
                    'font_family' => $theme->properties->fontFamily,
                    'font_size' => $theme->properties->fontSize,
                ],
                'created_at' => time_or_null($theme->created_at),
            ])
            ->all(),
        'audits' => Audit::query()
            ->orderBy('id')
            ->get()
            ->map(static fn (Audit $audit): array => [
                'id' => $audit->id,
                'user_type' => $audit->user_type,
                'user_id' => $audit->user_id,
                'event' => $audit->event,
                'auditable_type' => $audit->auditable_type,
                'auditable_id' => $audit->auditable_id,
                'old_values' => $audit->old_values,
                'new_values' => $audit->new_values,
                'url' => $audit->url,
                'ip_address' => $audit->ip_address,
                'user_agent' => $audit->user_agent,
                'tags' => $audit->tags,
                'created_at' => time_or_null($audit->created_at),
            ])
            ->all(),
        'password_resets' => DB::table('password_resets')
            ->orderBy('email')
            ->get()
            ->map(static fn (object $reset): array => [
                'email' => $reset->email,
                'token_matches' => Hash::check('reset-token', $reset->token),
                'created_at' => Carbon::parse($reset->created_at)->format('Y-m-d H:i:s'),
            ])
            ->all(),
    ];
}

function generate(): void
{
    Carbon::setTestNow('2026-11-30 12:34:56');

    $organization = Organization::query()->create(['name' => 'Fixture Örg/Ünïcode', 'slug' => 'fixture-org']);

    $admin = User::query()->create([
        'name' => 'Fixture Admin',
        'email' => 'fixture-admin@koel.test',
        'password' => PASSWORD,
        'organization_id' => $organization->id,
        'preferences' => UserPreferences::fromArray([
            'lastfm_session_key' => 'lastfm-session-key',
            'listenbrainz_token' => 'listenbrainz-token',
            'volume' => 3.5,
            'albums_view_mode' => 'list',
            'artists_sort_order' => 'DESC',
            'repeat_mode' => 'REPEAT_ALL',
            'crossfade_duration' => '5',
            'music_playback_speed' => 1.25,
            'transcode_quality' => 320,
            'home_blocks_order' => ['recently-played', 'most-played'],
            'current_equalizer_preset' => [
                'id' => 'eq-1',
                'name' => 'Rock',
                'preamp' => -1.5,
                'gains' => [1, 2, 3, 4, 5, 4, 3, 2, 1, 0.5],
            ],
            'equalizer_presets' => [
                ['id' => 'eq-1', 'name' => 'Rock', 'preamp' => -1.5, 'gains' => [1, 2, 3, 4, 5, 4, 3, 2, 1, 0.5]],
                ['id' => null, 'name' => 'Dropped: no ID', 'preamp' => 0, 'gains' => array_fill(0, 10, 0)],
            ],
            'theme' => 'violet',
            'make_uploads_public' => true,
        ]),
    ]);
    $admin->syncRoles(Role::ADMIN);
    $organization->claimOwnership($admin);

    Carbon::setTestNow('2026-11-30 13:00:00');
    $manager = User::query()->create([
        'name' => 'Fixture Mänager',
        'email' => 'fixture-manager@koel.test',
        'password' => null,
        'organization_id' => $organization->id,
        'invitation_token' => '7b0c2a3e-0000-4000-8000-000000000001',
        'invited_at' => now()->subDay(),
        'invited_by_id' => $admin->id,
        'avatar' => 'avatar-of-manager.webp',
        'sso_provider' => 'Google',
        'sso_id' => 'google-123',
        'deletion_requested_at' => now(),
    ]);
    $manager->forceFill([
        'two_factor_secret' => 'JBSWY3DPEHPK3PXP',
        'two_factor_recovery_codes' => ['abcde-12345', 'fghij-67890'],
        'two_factor_confirmed_at' => now(),
    ])->save();
    $manager->syncRoles(Role::MANAGER);

    $guest = User::query()->create([
        'name' => 'Fixture Guest',
        'email' => 'fixture-guest@koel.test',
        'password' => PASSWORD,
        'organization_id' => $organization->id,
    ]);
    $guest->syncRoles(Role::GUEST);
    // Preferences an older koel wrote: the `equalizer` alias, old view mode names, a numeric string,
    // an unknown key, and a secret that no longer decrypts.
    DB::table('users')
        ->where('id', $guest->id)
        ->update(['preferences' => json_encode([
            'equalizer' => ['id' => null, 'name' => 'Old', 'preamp' => '2', 'gains' => array_fill(0, 10, '1.5')],
            'albums_view_mode' => 'thumbnails',
            'radio_stations_view_mode' => 'list',
            'volume' => '5',
            'show_waveform' => 'no',
            'normalize_volume' => 'yes',
            'lyrics_zoom_level' => 2.7,
            'removed_preference' => 'ignored',
            'lastfm_session_key' => 'not-a-ciphertext',
        ])]);

    // A user with no role, which reads as the default role.
    User::query()->create([
        'name' => 'Fixture No Role',
        'email' => 'fixture-norole@koel.test',
        'password' => PASSWORD,
        'organization_id' => $organization->id,
        'preferences' => null,
    ]);

    Setting::set('fixture_string', 'https://example.com/ünïcode', $organization);
    Setting::set('fixture_array', ['a' => 1, 'b' => [true, null, 1.5, 2.0]]);
    Setting::set('fixture_float', 2.0, $organization);

    $admin->createToken('Fixture token', ['read', 'write'], now()->addDay());
    $token = $admin->createToken('Fixture wildcard token')->accessToken;
    $token->forceFill(['last_used_at' => now()])->save();

    Passkey::factory()->for($admin)->create([
        'name' => 'Fixture passkey',
        'credential_id' => 'credential-1',
        'credential' => ['aaguid' => '00000000-0000-0000-0000-000000000000', 'publicKey' => 'pk/ü', 'counter' => 3],
    ]);

    License::query()->create([
        'key' => 'ABCD-EFGH-IJKL-MNOP',
        'hash' => 'fixture-license-hash',
        'instance' => LicenseInstance::make(
            id: 'instance-1',
            name: 'Koel Plus',
            createdAt: '2024-01-05T10:26:51.000000Z',
        ),
        'meta' => LicenseMeta::make(
            customerId: '42',
            customerName: 'Fixture Cüstomer',
            customerEmail: 'customer@koel.test',
        ),
        'expires_at' => now()->addYear(),
    ]);

    Theme::query()->create([
        'name' => 'Fixture Theme',
        'user_id' => $admin->id,
        'thumbnail' => 'thumbnail.webp',
        'properties' => ThemeProperties::make('#ffffff', '#000000', 'background.webp', '#ff0000', 'Inter, sans', 14.5),
    ]);
    Theme::query()->create([
        'name' => 'Fixture Plain Theme',
        'user_id' => $admin->id,
        'properties' => ThemeProperties::make('', '#123456', '', '', '', 13.0),
    ]);

    (new Audit())->forceFill([
        'user_type' => User::class,
        'user_id' => $admin->id,
        'event' => 'updated',
        'auditable_type' => User::class,
        'auditable_id' => (string) $manager->id,
        'old_values' => ['name' => 'Old Näme'],
        'new_values' => ['name' => 'Fixture Mänager', 'url' => 'https://example.com/a'],
        'url' => 'https://koel.test/api/users/1',
        'ip_address' => '10.0.0.1',
        'user_agent' => 'Mozilla/5.0',
        'tags' => null,
    ])->save();

    DB::table('password_resets')->insert([
        'email' => 'fixture-admin@koel.test',
        'token' => Hash::make('reset-token'),
        'created_at' => now(),
    ]);

    echo
        json_encode(
            ['rows' => raw_rows(), 'views' => views()],
            JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_PRESERVE_ZERO_FRACTION,
        ),
        PHP_EOL
    ;
}

match ($mode) {
    'generate' => generate(),
    'read' => (static function (): void {
        insert_rows(json_decode(stream_get_contents(STDIN), true, flags: JSON_THROW_ON_ERROR)['rows']);
        echo
            json_encode(
                ['views' => views()],
                JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE | JSON_PRESERVE_ZERO_FRACTION,
            ),
            PHP_EOL
        ;
    })(),
};
