<?php

/**
 * The legacy app's side of rust/tests/it/passkeys.rs, run inside the legacy checkout against the
 * test's database. It plays a software authenticator (ES256, "none" attestation) with the P-256
 * key in <key.pem>, on the origin http://localhost (relying party ID "localhost").
 *
 *   php legacy.php register <email> <key.pem> <credential id>
 *       Registers the key for the user through PasskeyService (registration options, then the
 *       attestation). Prints {"id", "credential_id", "credential"}: the new passkeys row.
 *   php legacy.php login <key.pem> <credential id> <user handle>
 *       Signs in through PHP's HTTP kernel: GET api/me/passkey-login-options, then POST
 *       api/me/passkey-login with an assertion signed by the key. Prints {"status", "signed_in",
 *       "body"}.
 *
 * Credential IDs and user handles are base64url without padding.
 */

use App\Models\Passkey;
use App\Models\User;
use App\Services\Auth\PasskeyService;
use Illuminate\Contracts\Console\Kernel as ConsoleKernel;
use Illuminate\Contracts\Http\Kernel as HttpKernel;
use Illuminate\Http\Request;
use Laravel\Passkeys\Support\WebAuthn;
use Webauthn\PublicKeyCredential;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(ConsoleKernel::class)->bootstrap();

config(['passkeys.relying_party_id' => 'localhost', 'passkeys.allowed_origins' => ['http://localhost']]);

echo
    json_encode(match ($argv[1]) {
        'register' => register(User::query()->where('email', $argv[2])->firstOrFail(), $argv[3], $argv[4]),
        'login' => login($app, $argv[2], $argv[3], $argv[4]),
    })
;

function register(User $user, string $keyPath, string $credentialId): array
{
    $service = app(PasskeyService::class);
    $options = $service->generateRegistrationOptions($user);

    $details = openssl_pkey_get_details(openssl_pkey_get_private(file_get_contents($keyPath)));
    $cose = cbor([1 => 2, 3 => -7, -1 => 1, -2 => $details['ec']['x'], -3 => $details['ec']['y']]);
    $id = b64u_decode($credentialId);
    $authData =
        hash('sha256', $options['rp']['id'], true)
        . chr(0x45)
        . pack('N', 0)
        . str_repeat("\0", 16)
        . pack('n', strlen($id))
        . $id
        . $cose;

    $credential = [
        'id' => $credentialId,
        'rawId' => $credentialId,
        'type' => 'public-key',
        'response' => [
            'clientDataJSON' => b64u(clientData('webauthn.create', $options['challenge'])),
            'attestationObject' => b64u(cbor(['fmt' => 'none', 'attStmt' => [], 'authData' => $authData])),
            'transports' => ['internal'],
        ],
    ];

    $passkey = $service->registerPasskey(
        $user,
        'PHP key',
        WebAuthn::fromJson(json_encode($credential), PublicKeyCredential::class),
    );

    $row = Passkey::query()->findOrFail($passkey->id);

    return ['id' => $row->id, 'credential_id' => $row->credential_id, 'credential' => $row->credential];
}

function login($app, string $keyPath, string $credentialId, string $userHandle): array
{
    $kernel = $app->make(HttpKernel::class);
    $server = ['HTTP_ACCEPT' => 'application/json', 'CONTENT_TYPE' => 'application/json'];

    $options = json_decode(
        $kernel->handle(Request::create('api/me/passkey-login-options', server: $server))->getContent(),
        true,
    );

    $clientData = clientData('webauthn.get', $options['options']['challenge']);
    $authData = hash('sha256', $options['options']['rpId'], true) . chr(0x05) . pack('N', time());
    openssl_sign($authData . hash('sha256', $clientData, true), $signature, file_get_contents($keyPath), 'sha256');

    $response = $kernel->handle(Request::create('api/me/passkey-login', 'POST', server: $server, content: json_encode([
        'login_token' => $options['login_token'],
        'credential' => [
            'id' => $credentialId,
            'rawId' => $credentialId,
            'type' => 'public-key',
            'response' => [
                'clientDataJSON' => b64u($clientData),
                'authenticatorData' => b64u($authData),
                'signature' => b64u($signature),
                'userHandle' => $userHandle,
            ],
        ],
    ])));
    $body = json_decode($response->getContent(), true);

    return ['status' => $response->getStatusCode(), 'signed_in' => isset($body['token']), 'body' => $body];
}

function clientData(string $type, string $challenge): string
{
    return json_encode(['type' => $type, 'challenge' => $challenge, 'origin' => 'http://localhost']);
}

/** The CBOR WebAuthn needs: integers, byte strings (PHP strings), text keys and maps. */
function cbor(mixed $value): string
{
    $head = static function (int $major, int $n): string {
        return match (true) {
            $n < 24 => chr(($major << 5) | $n),
            $n < 0x100 => chr(($major << 5) | 24) . chr($n),
            $n < 0x10000 => chr(($major << 5) | 25) . pack('n', $n),
            default => chr(($major << 5) | 26) . pack('N', $n),
        };
    };

    if (is_int($value)) {
        return $value >= 0 ? $head(0, $value) : $head(1, -1 - $value);
    }

    if (is_array($value)) {
        $encoded = $head(5, count($value));

        foreach ($value as $key => $item) {
            $encoded .= (is_int($key) ? cbor($key) : $head(3, strlen($key)) . $key) . cbor($item);
        }

        return $encoded;
    }

    return $head(2, strlen($value)) . $value;
}

function b64u(string $value): string
{
    return rtrim(strtr(base64_encode($value), '+/', '-_'), '=');
}

function b64u_decode(string $value): string
{
    return base64_decode(strtr($value, '-_', '+/'));
}
