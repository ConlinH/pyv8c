"""Instrument the running cascade implementation, only inside a benchmark child."""
import ast
import inspect
from time import perf_counter_ns


def install(layout, state):
    original = layout._cascade
    original_candidates = layout.StyleRules.candidates
    original_matches = layout._selector_matches

    def candidates(self, element):
        result = original_candidates(self, element)
        row = getattr(state, 'record', None)
        if row is None:
            return result
        def counted():
            for item in result:
                row['candidate_rules'] += 1
                yield item
        return counted()

    def matches(element, group):
        result = original_matches(element, group)
        row = getattr(state, 'record', None)
        if row is not None:
            row['selector_checks'] += 1
            row['selector_hits'] += int(result)
        return result

    layout.StyleRules.candidates = candidates
    layout._selector_matches = matches
    tree = ast.parse(inspect.getsource(original))
    function = tree.body[0]
    boundaries = {
        'values = initial_values_for(element)': 'defaults',
        'parent_size = 16.0': 'inherit',
        'if str(getattr(element,': 'hints',
        'matched = []': 'match',
        'for *_, name, value in ordered:': 'apply',
        'changed = ': 'computed',
        'if matched:': 'resolve',
        "if str(values.get('color'": 'colors',
        'declared_size = ': 'font',
        'candidates = changed': 'lengths',
        "if getattr(element, '_animations', None):": 'finish',
        'return values': 'end',
    }
    seen, body, previous = set(), [], None
    for stmt in function.body:
        line = ast.unparse(stmt).splitlines()[0]
        key = next((k for k in boundaries if line.startswith(k)), None)
        if key is not None:
            assert key not in seen, key
            seen.add(key)
            if previous is not None:
                body += ast.parse(f'_now = _clock(); _sample[{previous!r}] += _now - _last; _last = _clock()').body
            else:
                body += ast.parse('_last = _clock()').body
            previous = boundaries[key]
        body.append(stmt)
    assert seen == boundaries.keys(), boundaries.keys() - seen
    function.body = ast.parse('_sample = _state.record').body + body
    namespace = dict(original.__globals__, _clock=perf_counter_ns, _state=state)
    # Count the actual loop inputs without changing which properties or units pass.
    loop = next(stmt for stmt in function.body if isinstance(stmt, ast.For)
                and ast.unparse(stmt.iter) == 'candidates')
    function.body.insert(function.body.index(loop), ast.parse(
        "_sample['length_candidates'] += len(candidates)").body[0])
    inner = next(stmt for stmt in loop.body if isinstance(stmt, ast.For))
    loop.body.insert(loop.body.index(inner), ast.parse(
        "_sample['length_terms'] += len(terms)").body[0])
    resolved = next(stmt for stmt in inner.body if isinstance(stmt, ast.If)
                    and ast.unparse(stmt.test) == 'resolved is not None')
    resolved.body.append(ast.parse("_sample['length_converted'] += 1").body[0])
    exec(compile(ast.fix_missing_locations(tree), '<cascade probe>', 'exec'), namespace)
    measured = namespace['_cascade']

    def wrapper(element, rules, cache=None):
        if getattr(state, 'record', None) is None:
            return original(element, rules, cache)
        return measured(element, rules, cache)

    layout._cascade = wrapper
