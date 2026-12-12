"""Deterministic native-tool/continuation SSE scenarios, never live-model proof.

Envelope reference: https://developers.openai.com/api/reference/resources/responses/streaming-events
Only synthetic prompts, callback tokens and keys enter this owned loopback peer.
"""
import json
import re
import threading


def frames(number, items):
    response = {'id': f'resp_probe_{number}', 'object': 'response', 'created_at': 1, 'model': 'gpt-5.5',
                'status': 'completed', 'output': items, 'usage': {'input_tokens': 1, 'output_tokens': 1,
                'total_tokens': 2, 'input_tokens_details': {'cached_tokens': 0}, 'output_tokens_details': {'reasoning_tokens': 0}}}
    result = [{'type': 'response.created', 'response': {**response, 'status': 'in_progress', 'output': [], 'usage': None}}]
    for index, item in enumerate(items):
        added = dict(item)
        if 'status' in added:
            added['status'] = 'in_progress'
        field, initial = {'function_call': ('arguments', ''), 'tool_search_call': ('arguments', {}),
                          'message': ('content', []), 'reasoning': ('summary', [])}[item['type']]
        added[field] = initial
        result.append({'type': 'response.output_item.added', 'output_index': index,
                       'item': added})
        if item['type'] == 'function_call':
            result.extend([{'type': 'response.function_call_arguments.delta', 'item_id': item['id'],
                            'output_index': index, 'delta': item['arguments']},
                           {'type': 'response.function_call_arguments.done', 'item_id': item['id'],
                            'output_index': index, 'arguments': item['arguments']}])
        elif item['type'] == 'reasoning':
            part = item['summary'][0]
            result.extend([{'type': 'response.reasoning_summary_part.added', 'item_id': item['id'],
                            'output_index': index, 'summary_index': 0, 'part': {**part, 'text': ''}},
                           {'type': 'response.reasoning_summary_text.delta', 'item_id': item['id'],
                            'output_index': index, 'summary_index': 0, 'delta': part['text']},
                           {'type': 'response.reasoning_summary_text.done', 'item_id': item['id'],
                            'output_index': index, 'summary_index': 0, 'text': part['text']},
                           {'type': 'response.reasoning_summary_part.done', 'item_id': item['id'],
                            'output_index': index, 'summary_index': 0, 'part': part}])
        elif item['type'] == 'message':
            part = item['content'][0]
            result.extend([{'type': 'response.content_part.added', 'item_id': item['id'], 'output_index': index,
                            'content_index': 0, 'part': {**part, 'text': ''}},
                           {'type': 'response.output_text.delta', 'item_id': item['id'], 'output_index': index,
                            'content_index': 0, 'delta': part['text'], 'logprobs': []},
                           {'type': 'response.output_text.done', 'item_id': item['id'], 'output_index': index,
                            'content_index': 0, 'text': part['text'], 'logprobs': []},
                           {'type': 'response.content_part.done', 'item_id': item['id'], 'output_index': index,
                            'content_index': 0, 'part': part}])
        result.append({'type': 'response.output_item.done', 'output_index': index, 'item': item})
    result.append({'type': 'response.completed', 'response': response})
    return result


def message(number, text):
    return {'id': f'msg_probe_{number}', 'type': 'message', 'role': 'assistant', 'status': 'completed',
            'phase': 'final_answer', 'content': [{'type': 'output_text', 'text': text, 'annotations': [], 'logprobs': []}]}


class ProbeScenario:
    def __init__(self, summary='supported', mode='normal', summary_gate=None):
        self.summary = summary
        self.mode = mode
        self.token = None
        self.summary_gate = summary_gate
        self.summary_entered = threading.Event()

    def __call__(self, request, number):
        tokens = re.findall(r'COMPATIBILITY_[a-f0-9]{32}', json.dumps(request.get('input')))
        if tokens:
            self.token = tokens[0]
        if self.mode.startswith('error:'):
            status = int(self.mode.split(':')[1])
            return status, {'error': {'message': 'synthetic invalid_api_key' if status == 401 else 'unsupported protocol', 'type': 'invalid_request_error'}}
        is_summary = (request.get('reasoning') or {}).get('summary') == 'auto'
        if is_summary:
            self.summary_entered.set()
            if self.summary_gate is not None:
                self.summary_gate.wait(timeout=15)
            if self.summary == 'unsupported':
                return 400, {'error': {'message': 'unsupported_parameter reasoning.summary', 'type': 'invalid_request_error'}}
            if self.summary == 'unrelated':
                return 401, {'error': {'message': 'synthetic invalid_api_key', 'type': 'invalid_request_error'}}
            items = [message(number, '399 is larger than 391.')]
            if self.summary == 'supported':
                items.insert(0, {'id': f'rs_probe_{number}', 'type': 'reasoning',
                                 'summary': [{'type': 'summary_text', 'text': '17 times 23 is 391; 19 times 21 is 399.'}]})
            return frames(number, items)
        if number == 1 and self.mode != 'missing_plan':
            name, arguments = 'update_plan', {'plan': [{'step': 'Compatibility check', 'status': 'completed'}]}
        elif ((number == 2 and self.mode != 'missing_plan') or (number == 1 and self.mode == 'missing_plan')
              or (number == 3 and self.mode == 'duplicate_ping')):
            name, arguments = 'agentsdock_compatibility_ping', {}
        else:
            assert self.token, 'native dynamic tool output did not reach the next model request'
            return frames(number, [message(number, self.token)])
        return frames(number, [{'id': f'fc_probe_{number}', 'type': 'function_call', 'call_id': f'call_probe_{number}',
                                'name': name, 'arguments': json.dumps(arguments), 'status': 'completed'}])
