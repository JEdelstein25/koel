<?php

/**
 * Records what laravel/ai v0.7.0 sends to the chat/completions labs (DeepSeek, Groq, Mistral,
 * OpenRouter) for one agent prompt with two tools, against faked HTTP answers, into
 * tests/fixtures/ai/chat-completions/<lab>.json. The Rust gateway tests (rust/tests/ai.rs) replay
 * the same answers and compare the request bodies with these.
 *
 * Usage, from the repository root: php scripts/ai-fixtures/record.php [legacy checkout]
 * (default /home/user/workspace/koel-legacy). Needs PHP and the legacy app's vendor directory.
 */

namespace AiFixtures;

use Illuminate\Contracts\JsonSchema\JsonSchema;
use Illuminate\Http\Client\Request as HttpRequest;
use Illuminate\Support\Facades\Http;
use Laravel\Ai\Attributes\Temperature;
use Laravel\Ai\Attributes\UseCheapestModel;
use Laravel\Ai\Contracts\Agent;
use Laravel\Ai\Contracts\Conversational;
use Laravel\Ai\Contracts\HasTools;
use Laravel\Ai\Contracts\Tool;
use Laravel\Ai\Messages\AssistantMessage;
use Laravel\Ai\Messages\ToolResultMessage;
use Laravel\Ai\Messages\UserMessage;
use Laravel\Ai\Promptable;
use Laravel\Ai\Providers\Tools\WebSearch;
use Laravel\Ai\Responses\Data\ToolCall;
use Laravel\Ai\Responses\Data\ToolResult;
use Laravel\Ai\Tools\Request;

$legacy = $argv[1] ?? '/home/user/workspace/koel-legacy';
$out = dirname(__DIR__, 2) . '/tests/fixtures/ai/chat-completions';

require "$legacy/vendor/autoload.php";
$app = require "$legacy/bootstrap/app.php";
$app->make(\Illuminate\Contracts\Console\Kernel::class)->bootstrap();

class LookupArtist implements Tool
{
    public function description(): string
    {
        return 'Look up an artist in the library. Use it for "who is" questions.';
    }

    public function schema(JsonSchema $schema): array
    {
        return [
            'artist' => $schema->string()->description('The artist name, such as AC/DC')->required(),
            'limit' => $schema->integer()->description('How many albums to list')->min(1)->max(10),
        ];
    }

    public function handle(Request $request): string
    {
        return "Artist: {$request['artist']} — \"albums\": {$request['limit']}";
    }
}

class GetTime implements Tool
{
    public function description(): string
    {
        return 'Tell the current time.';
    }

    public function schema(JsonSchema $schema): array
    {
        return [];
    }

    public function handle(Request $request): string
    {
        return '12:00';
    }
}

#[UseCheapestModel]
#[Temperature(0)]
class FixtureAgent implements Agent, Conversational, HasTools
{
    use Promptable;

    public bool $webSearch = false;

    public function instructions(): string
    {
        return "You are a test assistant.\nAnswer in Markdown.";
    }

    /** A previous turn with one tool call, as the conversation store reloads it. */
    public function messages(): iterable
    {
        $call = new ToolCall('call_0', 'GetTime', [], 'call_0');

        return [
            new UserMessage('What time is it?'),
            new AssistantMessage('', collect([$call])),
            new ToolResultMessage(collect([new ToolResult('call_0', 'GetTime', [], '11:00', 'call_0')])),
            new AssistantMessage('It is 11:00.'),
        ];
    }

    public function tools(): iterable
    {
        return [new LookupArtist(), new GetTime(), ...($this->webSearch ? [new WebSearch()] : [])];
    }
}

/** Forget earlier fakes and recorded requests. */
function freshHttp(): void
{
    app()->instance(\Illuminate\Http\Client\Factory::class, new \Illuminate\Http\Client\Factory());
    Http::clearResolvedInstances();
}

function completion(string $model, array $message, string $finishReason): array
{
    return [
        'id' => 'chatcmpl-fixture',
        'object' => 'chat.completion',
        'created' => 1764633600,
        'model' => $model,
        'choices' => [[
            'index' => 0,
            'message' => ['role' => 'assistant', ...$message],
            'finish_reason' => $finishReason,
        ]],
        'usage' => ['prompt_tokens' => 120, 'completion_tokens' => 30, 'total_tokens' => 150],
    ];
}

function toolCallsAnswer(string $lab, string $model): array
{
    return completion(
        $model,
        [
            'content' => null,
            ...($lab === 'deepseek' ? ['reasoning_content' => 'The user asks about Sigur Rós and the time.'] : []),
            'tool_calls' => [
                [
                    'id' => 'call_1',
                    'type' => 'function',
                    'function' => ['name' => 'LookupArtist', 'arguments' => '{"artist":"Sigur Rós / Jónsi","limit":3}'],
                ],
                ['id' => 'call_2', 'type' => 'function', 'function' => ['name' => 'GetTime', 'arguments' => '{}']],
            ],
        ],
        'tool_calls',
    );
}

$prompt = 'Who is Sigur Rós, and what time is it?';
$labs = ['deepseek', 'groq', 'mistral', 'openrouter'];

if (!is_dir($out)) {
    mkdir($out, 0o755, true);
}

foreach ($labs as $lab) {
    config(["ai.providers.$lab.key" => "test-key-$lab"]);
    $model = app(\Laravel\Ai\AiManager::class)->textProvider($lab)->cheapestTextModel();

    // A tool-call answer, then the final text.
    $answers = [
        toolCallsAnswer($lab, $model),
        completion($model, ['content' => 'Sigur Rós is an Icelandic band. It is 12:00.'], 'stop'),
    ];

    freshHttp();
    Http::fake(['*' => Http::sequence(array_map(static fn ($a) => Http::response($a), $answers))]);
    Http::preventStrayRequests();

    $response = (new FixtureAgent())->prompt($prompt, provider: $lab);

    $exchange = [];

    foreach (Http::recorded() as $i => [$request]) {
        /** @var HttpRequest $request */
        $exchange[] = [
            'request' => [
                'method' => $request->method(),
                'url' => $request->url(),
                'headers' => [
                    'authorization' => $request->header('Authorization')[0] ?? null,
                    'content-type' => $request->header('Content-Type')[0] ?? null,
                    'accept' => $request->header('Accept')[0] ?? null,
                ],
                'body' => json_decode($request->body()),
            ],
            'response' => $answers[$i],
        ];
    }

    // The tool loop's cap: with two tools, round(2 * 1.5) = 3 requests, then it stops even though
    // the model still asks for tools.
    freshHttp();
    Http::fake(['*' => Http::response(toolCallsAnswer($lab, $model))]);
    $capped = (new FixtureAgent())->prompt($prompt, provider: $lab);
    $cappedRequests = count(Http::recorded());

    // These labs refuse provider tools such as WebSearch before sending anything.
    $agent = new FixtureAgent();
    $agent->webSearch = true;

    try {
        $agent->prompt($prompt, provider: $lab);
        $webSearchError = null;
    } catch (\Throwable $e) {
        $webSearchError = ['class' => $e::class, 'message' => $e->getMessage()];
    }

    $fixture = [
        'lab' => $lab,
        'model' => $model,
        'key' => "test-key-$lab",
        'prompt' => $prompt,
        'exchange' => $exchange,
        'text' => $response->text,
        'tool_results' => $response->toolResults->map(static fn (ToolResult $r) => [
            'id' => $r->id,
            'name' => $r->name,
            'arguments' => $r->arguments,
            'result' => $r->result,
        ])->all(),
        'step_cap' => ['requests' => $cappedRequests, 'steps' => count($capped->steps), 'text' => $capped->text],
        'web_search_error' => $webSearchError,
    ];

    file_put_contents(
        "$out/$lab.json",
        json_encode($fixture, JSON_PRETTY_PRINT | JSON_UNESCAPED_SLASHES | JSON_UNESCAPED_UNICODE) . "\n",
    );

    echo "$lab: " . count($exchange) . " requests\n";
}
