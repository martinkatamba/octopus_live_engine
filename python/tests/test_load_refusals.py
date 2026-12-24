"""Mistakes that used to load and then quietly change what runs, refused
instead (the tutorial's 3, 6 and 7), on both engines:

- an operator no engine knows, in a `condition` or a `conditions` group
  (D3), which was false, so a typo took the other branch;
- a `jump_to` that names no step of its flow, which was ignored;
- a route's `input_model` or `output_model` that names no registered model,
  which turned validation off (refused when the app is built)."""

import importlib.util

import pytest

from octopus_live.engine import OctopusLiveEngine

needs_core = pytest.mark.skipif(importlib.util.find_spec("octopus_core") is None,
                                reason="octopus_core is not installed")

SHOP = """
workflow_name: shop
version: "1.0.0"
api:
  - route: /api/v1/checkout
    method: POST
    steps:
      - id: step_price
        activity: Price
      - id: step_free_shipping
        conditions:
          match: any
          conditions:
            - field: subtotal_cents
              operator: {operator}
              value: 5000
        then:
          - id: step_ship_free
            activity: ShipFree
            jump_to: {jump}
      - id: step_receipt
        activity: Receipt
"""


@pytest.fixture(params=[pytest.param("core", marks=needs_core), "python"])
def engine(request):
    return request.param


def load(engine, tmp_path, operator="greater_than_or_equal", jump="step_receipt"):
    e = OctopusLiveEngine(engine=engine)
    for name in ("Price", "ShipFree", "Receipt"):
        e.register_activity(name, lambda p: {})
    (tmp_path / "shop.yaml").write_text(SHOP.format(operator=operator, jump=jump))
    e.load_blueprint_file(str(tmp_path / "shop.yaml"))
    return e


def test_the_shop_loads_as_written(engine, tmp_path):
    # A jump out of a branch to a step of the same route is fine, and so are
    # the short forms and any case.
    load(engine, tmp_path)
    load(engine, tmp_path, operator="GTE")


def test_an_unknown_operator_in_a_conditions_group_is_refused(engine, tmp_path):
    with pytest.raises(Exception, match="unknown operator") as err:
        load(engine, tmp_path, operator="greater_then")
    assert "greater_then" in str(err.value)
    assert "step_free_shipping" in str(err.value)


def test_an_unknown_operator_in_a_condition_is_refused(engine, tmp_path):
    e = OctopusLiveEngine(engine=engine)
    (tmp_path / "bp.yaml").write_text("""
workflow_name: tiers
version: "1.0.0"
steps:
  - id: vip
    condition:
      field: tier
      operator: equal_to
      value: gold
      then_steps:
        - id: upgrade
          activity: Upgrade
""")
    with pytest.raises(Exception, match="unknown operator"):
        e.load_blueprint_file(str(tmp_path / "bp.yaml"))


def test_a_jump_to_nowhere_is_refused(engine, tmp_path):
    with pytest.raises(Exception, match="no step of this flow") as err:
        load(engine, tmp_path, jump="step_reciept")
    assert "step_reciept" in str(err.value)


def test_a_jump_into_another_route_is_refused(engine, tmp_path):
    # Each route is its own flow; a jump can't leave it.
    e = OctopusLiveEngine(engine=engine)
    (tmp_path / "bp.yaml").write_text("""
workflow_name: two
version: "1.0.0"
api:
  - route: /a
    method: POST
    steps:
      - id: a1
        activity: A
        jump_to: b1
  - route: /b
    method: POST
    steps:
      - id: b1
        activity: B
""")
    with pytest.raises(Exception, match="no step of this flow"):
        e.load_blueprint_file(str(tmp_path / "bp.yaml"))


MODELS = """
workflow_name: carts
version: "1.0.0"
api:
  - route: /api/v1/carts
    method: POST
    input_model: CartRequest
    output_model: CartAnswer
    steps:
      - id: price
        activity: Price
        is_output: true
"""


@pytest.mark.parametrize("missing", ["CartRequest", "CartAnswer"])
def test_a_route_naming_an_unregistered_model_is_refused(engine, tmp_path, missing):
    from pydantic import BaseModel

    class Model(BaseModel):
        total: int = 0

    e = OctopusLiveEngine(engine=engine)
    e.register_activity("Price", lambda p: {"total": 1})
    for name in ("CartRequest", "CartAnswer"):
        if name != missing:
            e.register_model(name, Model)
    (tmp_path / "bp.yaml").write_text(MODELS)
    e.load_blueprint_file(str(tmp_path / "bp.yaml"))
    with pytest.raises(ValueError, match=f"'{missing}' is not registered"):
        e.create_api_app()

    e.register_model(missing, Model)
    e.create_api_app()
