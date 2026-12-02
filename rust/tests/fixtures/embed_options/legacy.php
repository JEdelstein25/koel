<?php

/**
 * PHP's encrypted embed options, for tests/it/embed_options.rs.
 *
 * Record the known answers (payloads the legacy app encrypted, and what its fromEncrypted() reads
 * from them in Community and in Plus):
 *
 *     env -i PATH="$PATH" php tests/fixtures/embed_options/legacy.php /home/user/workspace/koel-legacy \
 *         > tests/fixtures/embed_options/php-payloads.json
 *
 * Read payloads the way the legacy app does: `verify` reads {"key", "previous_keys", "payloads"}
 * from stdin and prints, per payload, {"community": toArray(), "plus": toArray()} of
 * EmbedOptions::fromEncrypted().
 */

use App\Exceptions\MethodNotImplementedException;
use App\Facades\License;
use App\Models\License as LicenseModel;
use App\Services\License\Contracts\LicenseServiceInterface;
use App\Values\EmbedOptions;
use App\Values\License\LicenseStatus;
use Illuminate\Contracts\Console\Kernel;

$legacy = rtrim($argv[1] ?? '', '/');
$mode = $argv[2] ?? 'generate';

if (!is_file("$legacy/bootstrap/app.php")) {
    fwrite(STDERR, "Usage: php legacy.php <legacy app directory> [generate|verify]\n");
    exit(1);
}

const KEY = 'base64:u8YGkMzKYSb8m3KxJ2Ag8Gv5hm1cJ8QxnLZ0zVsJ0yI=';

const OLD_KEY = 'base64:1JyB7CxJvUMbBm6w7zSikWJuCMO3yTjm6c5nYSJtX1g=';

foreach ([
    'APP_KEY' => KEY,
    'LOG_CHANNEL' => 'null',
    'CACHE_STORE' => 'array',
] as $name => $value) {
    putenv("$name=$value");
    $_ENV[$name] = $value;
    $_SERVER[$name] = $value;
}

require "$legacy/vendor/autoload.php";

set_exception_handler(static function (Throwable $e): never {
    fwrite(STDERR, (string) $e);
    exit(1);
});

$app = require "$legacy/bootstrap/app.php";
$app->make(Kernel::class)->bootstrap();

$edition = static function (bool $plus): void {
    License::swap(new class($plus) implements LicenseServiceInterface {
        public function __construct(
            private readonly bool $plus,
        ) {}

        public function activate(string $key): LicenseModel
        {
            throw MethodNotImplementedException::method(__METHOD__);
        }

        public function deactivate(LicenseModel $license): void
        {
            throw MethodNotImplementedException::method(__METHOD__);
        }

        public function getStatus(bool $checkCache = true): LicenseStatus
        {
            throw MethodNotImplementedException::method(__METHOD__);
        }

        public function isPlus(): bool
        {
            return $this->plus;
        }

        public function isCommunity(): bool
        {
            return !$this->plus;
        }
    });
};

$read = static function (string $payload) use ($edition): array {
    $edition(false);
    $community = EmbedOptions::fromEncrypted($payload)->toArray();
    $edition(true);
    $plus = EmbedOptions::fromEncrypted($payload)->toArray();

    return ['community' => $community, 'plus' => $plus];
};

if ($mode === 'verify') {
    $input = json_decode(stream_get_contents(STDIN), true, flags: JSON_THROW_ON_ERROR);
    config(['app.key' => $input['key'], 'app.previous_keys' => $input['previous_keys']]);
    app()->forgetInstance('encrypter');
    Illuminate\Support\Facades\Crypt::clearResolvedInstances();

    echo json_encode(array_map($read, $input['payloads'])), "\n";
    exit(0);
}

config(['app.previous_keys' => [OLD_KEY]]);

$cases = [];

// What EmbedOptions::encrypt() makes, in each edition.
foreach ([
    ['defaults', 'classic', 'full', false],
    ['compact', 'classic', 'compact', false],
    ['theme', 'cat', 'full', false],
    ['preview', 'classic', 'full', true],
    ['everything', 'cat', 'compact', true],
    ['non-ASCII theme', 'ねこ "quoted";', 'compact', true],
    ['32 characters', str_repeat('é', 32), 'full', false],
] as [$name, $theme, $layout, $preview]) {
    foreach (['community' => false, 'plus' => true] as $editionName => $plus) {
        $edition($plus);
        $payload = EmbedOptions::make($theme, $layout, $preview)->encrypt();
        $cases[] = [
            'name' => "encrypt/$editionName/$name",
            'input' => ['theme' => $theme, 'layout' => $layout, 'preview' => $preview, 'edition' => $editionName],
            'payload' => $payload,
            'plaintext' => Crypt::decryptString($payload),
            'read' => $read($payload),
        ];
    }
}

// Values encrypt() never makes, which fromEncrypted() still has to read like PHP.
foreach ([
    'unsorted with defaults' => ['theme' => 'cat', 'layout' => 'full', 'preview' => false],
    'integer theme' => ['theme' => 7, 'layout' => 'compact'],
    'bool theme' => ['theme' => true],
    'string preview' => ['preview' => '1'],
    'zero string preview' => ['preview' => '0'],
    'integer preview' => ['preview' => 2],
    'float preview' => ['preview' => 0.5],
    'null theme' => ['theme' => null, 'layout' => 'compact'],
    'array preview' => ['preview' => [], 'layout' => 'compact'],
    'unknown layout' => ['layout' => 'tiny'],
    'extra and integer keys' => ['layout' => 'compact', 'color' => 'red', 0 => 'zero'],
    'empty array' => [],
    'list' => ['cat', 'compact'],
    'string' => 'cat',
    'integer' => 42,
    'null' => null,
] as $name => $value) {
    $payload = encrypt($value);
    $cases[] = ['name' => "raw/$name", 'payload' => $payload, 'read' => $read($payload)];
}

$payload = Crypt::encryptString('a:1:{s:6:"layout";s:7:"compact";}junk');
$cases[] = ['name' => 'raw/trailing bytes', 'payload' => $payload, 'read' => $read($payload)];
$payload = Crypt::encryptString('compact');
$cases[] = ['name' => 'raw/not serialized', 'payload' => $payload, 'read' => $read($payload)];

config(['app.key' => OLD_KEY, 'app.previous_keys' => []]);
app()->forgetInstance('encrypter');
Crypt::clearResolvedInstances();
$edition(true);
$payload = EmbedOptions::make('cat', 'compact', true)->encrypt();
config(['app.key' => KEY, 'app.previous_keys' => [OLD_KEY]]);
app()->forgetInstance('encrypter');
Crypt::clearResolvedInstances();
$cases[] = ['name' => 'previous key', 'payload' => $payload, 'read' => $read($payload)];

foreach (['foo', '', 'eyJpdiI6IiJ9'] as $garbage) {
    $cases[] = ['name' => "garbage/'$garbage'", 'payload' => $garbage, 'read' => $read($garbage)];
}

echo
    json_encode(
        ['key' => KEY, 'old_key' => OLD_KEY, 'cases' => $cases],
        JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE,
    ),
    "\n"
;
