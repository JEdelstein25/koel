<?php

/**
 * The PHP side of rust/tests/crypt.rs: Laravel's Crypt facade in the legacy app, with each test key
 * set as APP_KEY in turn.
 *
 *   php crypt.php <legacy-koel-path> generate   encrypts every sample with Crypt::encryptString and
 *       Crypt::encrypt under each key and prints {"keys", "payloads"}. Its output is
 *       php-payloads.json.
 *   php crypt.php <legacy-koel-path> decrypt    reads [{"key", "method", "payload"}] on stdin, written
 *       by Rust, and prints the plaintext Crypt::decryptString or Crypt::decrypt returns for each
 *       (or {"error": message}).
 */

use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Facades\Crypt;

[, $legacy, $mode] = $argv;

require $legacy . '/vendor/autoload.php';
$app = require $legacy . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

set_exception_handler(static function (Throwable $e): never {
    fwrite(STDERR, (string) $e . PHP_EOL);
    exit(1);
});

/** Test keys, not secrets: APP_KEY's base64 form, and a raw 32-byte key. */
const KEYS = [
    'base64' => 'base64:YKm1Z+32XyaCOcdoWnXO2zbIDdD+sErOmvZhCoe+X68=',
    'raw' => 'koel-known-answer-raw-key-32byte',
];

/**
 * A license key's shape, the empty string, exactly one AES block (so padding adds a whole block),
 * multi-byte UTF-8 with quotes and a serialized-looking tail (serialize() counts bytes), and a long
 * value with `/` and `+`.
 */
const SAMPLES = [
    'ABCD-EFGH-IJKL-MNOP',
    '',
    'exactly sixteen!',
    'Ünïcode ✓ 日本語 "quoted"; s:3:"x";',
    'https://example.com/a+b/c?d=e&f=g — a value longer than three AES blocks, with slashes/plus+',
];

const METHODS = ['encryptString', 'encrypt'];

function use_key(string $name): void
{
    config(['app.key' => KEYS[$name]]);
    app()->forgetInstance('encrypter');
    Crypt::clearResolvedInstance('encrypter');
}

if ($mode === 'generate') {
    $payloads = [];

    foreach (array_keys(KEYS) as $key) {
        use_key($key);

        foreach (METHODS as $method) {
            foreach (SAMPLES as $plaintext) {
                $payloads[] = [
                    'key' => $key,
                    'method' => $method,
                    'plaintext' => $plaintext,
                    'payload' => Crypt::$method($plaintext),
                ];
            }
        }
    }

    echo
        json_encode(
            ['keys' => KEYS, 'payloads' => $payloads],
            JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE,
        ),
        PHP_EOL
    ;
} elseif ($mode === 'decrypt') {
    $results = [];

    foreach (json_decode(stream_get_contents(STDIN), true, flags: JSON_THROW_ON_ERROR) as $item) {
        use_key($item['key']);

        try {
            $results[] = $item['method'] === 'encrypt'
                ? Crypt::decrypt($item['payload'])
                : Crypt::decryptString($item['payload']);
        } catch (Throwable $e) {
            $results[] = ['error' => $e->getMessage()];
        }
    }

    echo json_encode($results, JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE), PHP_EOL;
} else {
    throw new InvalidArgumentException("Unknown mode $mode");
}
