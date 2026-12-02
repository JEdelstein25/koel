<?php

/**
 * The legacy app's side of tests/ai_conversations.rs, run inside the legacy checkout against the
 * test's database. KoelAssistant runs with laravel/ai's fake gateway, so no AI provider is called.
 *
 *   php legacy.php write <user>        Starts a conversation as the user: one GetCurrentSong tool
 *                                      call, an answer, and a generated title. Prints
 *                                      {"conversation_id"}.
 *   php legacy.php continue <id> <user>
 *                                      Continues conversation <id> as the user with one prompt and
 *                                      prints {"loaded": the messages the agent sent before the
 *                                      prompt, "conversation_id"}.
 *   php legacy.php load <id>           Prints {"messages": what the store loads for conversation
 *                                      <id>, "title", "rows": [{role, user_id, agent}],
 *                                      "reencoded": whether each row's JSON columns are exactly
 *                                      what json_encode writes for their decoded value}.
 */

use App\Ai\Agents\KoelAssistant;
use App\Ai\AiRequestContext;
use App\Models\User;
use Illuminate\Contracts\Console\Kernel;
use Illuminate\Support\Facades\DB;
use Laravel\Ai\Contracts\ConversationStore;
use Laravel\Ai\Messages\AssistantMessage;
use Laravel\Ai\Messages\ToolResultMessage;
use Laravel\Ai\Responses\Data\ToolCall;

require getcwd() . '/vendor/autoload.php';
$app = require getcwd() . '/bootstrap/app.php';
$app->make(Kernel::class)->bootstrap();

echo
    json_encode(match ($argv[1]) {
        'write' => write(User::query()->findOrFail($argv[2])),
        'continue' => continueConversation($argv[2], User::query()->findOrFail($argv[3])),
        'load' => load($argv[2]),
    })
;

function agent(User $user): KoelAssistant
{
    app()->instance(AiRequestContext::class, new AiRequestContext(user: $user));

    return KoelAssistant::make();
}

function write(User $user): array
{
    // The prompt's steps, then the title the middleware asks the same gateway for.
    KoelAssistant::fake([
        new ToolCall('call_php_1', 'GetCurrentSong', [], 'call_php_1'),
        'Nothing is playing — want some Sigur Rós / Jónsi?',
        'Current Song Question',
    ]);

    $response = agent($user)->forUser($user)->prompt("What's playing / right now?", provider: 'openai');

    return ['conversation_id' => $response->conversationId];
}

function continueConversation(string $id, User $user): array
{
    KoelAssistant::fake(['PHP picks it up from here.']);

    $agent = agent($user)->continue($id, as: $user);
    $loaded = serialize_messages($agent->messages());
    $response = $agent->prompt('And after that, from PHP?', provider: 'openai');

    return ['loaded' => $loaded, 'conversation_id' => $response->conversationId];
}

function load(string $id): array
{
    $rows = DB::table('agent_conversation_messages')->where('conversation_id', $id)->orderBy('id')->get();
    $reencoded = $rows->every(static function ($row): bool {
        foreach (['attachments', 'tool_calls', 'tool_results', 'usage', 'meta'] as $column) {
            if (json_encode(json_decode($row->$column, true)) !== $row->$column) {
                return false;
            }
        }

        return true;
    });

    return [
        'messages' => serialize_messages(app(ConversationStore::class)->getLatestConversationMessages($id, 100)->all()),
        'title' => DB::table('agent_conversations')->where('id', $id)->value('title'),
        'rows' => $rows->map(static fn ($row) => [
            'role' => $row->role,
            'user_id' => (int) $row->user_id,
            'agent' => $row->agent,
        ])->all(),
        'reencoded' => $reencoded,
    ];
}

/** The messages as tests/ai_conversations.rs serializes Rust's. */
function serialize_messages(iterable $messages): array
{
    $serialized = [];

    foreach ($messages as $message) {
        $serialized[] = match (true) {
            $message instanceof ToolResultMessage => [
                'type' => 'tool_results',
                'tool_results' => $message->toolResults->map(static fn ($result) => [
                    'id' => $result->id,
                    'name' => $result->name,
                    'arguments' => $result->arguments,
                    'result' => $result->result,
                    'result_id' => $result->resultId,
                ])->all(),
            ],
            $message instanceof AssistantMessage => [
                'type' => 'assistant',
                'content' => $message->content,
                'tool_calls' => $message->toolCalls->map(static fn ($call) => [
                    'id' => $call->id,
                    'name' => $call->name,
                    'arguments' => $call->arguments,
                    'result_id' => $call->resultId,
                ])->all(),
            ],
            default => ['type' => $message->role->value, 'content' => $message->content],
        };
    }

    return $serialized;
}
