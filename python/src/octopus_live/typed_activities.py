"""Typed activities: a Pydantic model as an activity's input, its output, or both.

An activity whose first parameter is annotated with a Pydantic model gets the
job's data as that model, and one that returns a model has it turned back
into a dict (JSON values: a Decimal or a datetime becomes a string) before
it is merged into the job. Activities typed as dicts, or not typed at all,
are registered as they are.

The model gets only the fields it declares (by name or alias), so the
engine's own keys (`job_id`, `client_ip`, `_injected_*`, ...) don't trip a
strict model; one with `extra="allow"` gets all the data. When the data
doesn't fit, the activity doesn't run: `ActivityInputError` (a 422, so it is
not retried) names each field and why, never its value.
"""

import functools
import inspect
import typing
from typing import Any, Callable, Dict, Optional, Set, Type

from pydantic import BaseModel, ValidationError


class ActivityInputError(ValueError):
    """The job's data doesn't fit a typed activity's input model.

    A 422: it isn't retried, and a blueprint `exceptions` entry can match it
    by name (`exception: ActivityInputError`)."""

    status_code = 422


def _model(annotation: Any) -> Optional[Type[BaseModel]]:
    return annotation if isinstance(annotation, type) and issubclass(annotation, BaseModel) else None


def _signature_models(func: Callable[..., Any]):
    """The input model (the first parameter's) and the output model, if any."""
    try:
        sig = inspect.signature(func)
    except (TypeError, ValueError):
        return None, None
    try:
        hints = typing.get_type_hints(func)
    except Exception:
        # An annotation that can't be resolved (a name defined later, say):
        # use the ones that are already classes.
        hints = {name: p.annotation for name, p in sig.parameters.items()}
        hints["return"] = sig.return_annotation
    params = [p for p in sig.parameters.values()
              if p.kind in (p.POSITIONAL_ONLY, p.POSITIONAL_OR_KEYWORD)]
    in_model = _model(hints.get(params[0].name)) if params else None
    return in_model, _model(hints.get("return"))


def _input_keys(model: Type[BaseModel]) -> Optional[Set[str]]:
    """The data keys the model reads, or None for all of them (`extra="allow"`)."""
    if model.model_config.get("extra") == "allow":
        return None
    keys: Set[str] = set()
    for name, field in model.model_fields.items():
        keys.add(name)
        for alias in (field.alias, field.validation_alias):
            if isinstance(alias, str):
                keys.add(alias)
    return keys


def _dump(result: Any) -> Any:
    return result.model_dump(mode="json", by_alias=True) if isinstance(result, BaseModel) else result


def typed_activity(func: Callable[..., Any]) -> Callable[..., Any]:
    """`func`, taking and returning dicts as the engines call it, when its
    signature names a Pydantic model; else `func` itself."""
    if getattr(func, "__octopus_typed__", False):
        return func
    in_model, out_model = _signature_models(func)
    if in_model is None and out_model is None:
        return func

    keys = _input_keys(in_model) if in_model is not None else None

    def to_input(payload: Dict[str, Any]) -> Any:
        if in_model is None:
            return payload
        data = payload if keys is None else {k: v for k, v in payload.items() if k in keys}
        try:
            return in_model.model_validate(data)
        except ValidationError as ex:
            where = "; ".join(
                f"{'.'.join(str(p) for p in err['loc']) or '(input)'}: {err['msg']}"
                for err in ex.errors(include_url=False, include_input=False, include_context=False)
            )
            name = getattr(func, "__name__", "activity")
            raise ActivityInputError(f"{name}: the data doesn't fit {in_model.__name__}: {where}") from None

    if inspect.iscoroutinefunction(func):
        @functools.wraps(func)
        async def wrapper(payload: Dict[str, Any]) -> Any:
            return _dump(await func(to_input(payload)))
    else:
        @functools.wraps(func)
        def wrapper(payload: Dict[str, Any]) -> Any:
            return _dump(func(to_input(payload)))

    wrapper.__octopus_typed__ = True  # type: ignore[attr-defined]
    return wrapper
