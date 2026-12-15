"""Typed activities: Pydantic models as an activity's input and output, each
step's output feeding the next step's input. Both engines."""

import asyncio
import importlib.util
import time
from datetime import datetime, timezone
from decimal import Decimal
from enum import Enum
from typing import Any, Dict, List, Optional

import pytest
from pydantic import BaseModel, ConfigDict, Field
from starlette.testclient import TestClient

from octopus_live import ActivityInputError, typed_activity
from octopus_live.engine import OctopusLiveEngine

ENGINES = ["python", pytest.param("core", marks=pytest.mark.skipif(
    importlib.util.find_spec("octopus_core") is None, reason="octopus_core is not installed"))]


# --- the checkout chain -------------------------------------------------

class Currency(str, Enum):
    USD = "USD"
    EUR = "EUR"


class CartItemInput(BaseModel):
    sku: str = "UNKNOWN"
    name: str = "Item"
    quantity: int
    unit_price: float


class Customer(BaseModel):
    id: str
    email: str


class CheckoutRequest(BaseModel):
    customer: Customer
    items: List[CartItemInput]
    currency: Currency = Currency.USD


class NormalizedLine(BaseModel):
    sku: str
    name: str
    quantity: int
    unit_price: float
    line_total: float


class NormalizedCart(BaseModel):
    normalized_items: List[NormalizedLine]


class ReserveInput(BaseModel):
    line: NormalizedLine
    index: int = Field(alias="_index")


class Reservation(BaseModel):
    reservation_id: str


class Outcome(BaseModel):
    index: int
    item: NormalizedLine
    output: Optional[Reservation] = None
    error: Optional[str] = None


class Collected(BaseModel):
    total: int
    succeeded: List[Outcome]
    failed: List[Outcome]


class OrderTotalsInput(BaseModel):
    normalized_items: List[NormalizedLine]
    tax_rate: Decimal = Decimal("0.18")
    currency: Currency


class OrderTotals(BaseModel):
    subtotal: Decimal
    tax_amount: Decimal
    total_amount: Decimal
    currency: Currency
    computed_at: datetime


class DiscountInput(BaseModel):
    total_amount: Decimal


class Discounted(BaseModel):
    discount: Decimal
    total_amount: Decimal  # replaces the earlier total


class ReceiptInput(BaseModel):
    job_id: str
    customer: Customer
    normalized_items: List[NormalizedLine]
    reservations: Collected
    total_amount: Decimal
    discount: Optional[Decimal] = None
    currency: Currency
    computed_at: datetime


class Receipt(BaseModel):
    order_ref: str
    email: str
    reserved: int
    not_reserved: List[str]
    total: Decimal
    discount: Optional[Decimal]
    currency: Currency
    computed_at: datetime
    types: Dict[str, str]


class EmailInput(BaseModel):
    customer: Customer
    total_amount: Decimal
    job_id: str


CHECKOUT = """
workflow_name: checkout
version: "1.0.0"
api:
  - route: /api/v1/checkout
    method: POST
    input_model: CheckoutRequest
    output_model: Receipt
    steps:
      - id: step_normalize
        activity: NormalizeCart
      - id: step_reserve_each
        activity: ReserveLine
        loop:
          items_field: normalized_items
          item_variable: line
          continue_on_error: true
          collect: reservations
      - id: step_totals
        activity: CalculateOrderTotal
      - id: step_big_order
        condition:
          field: total_amount
          operator: greater_than
          value: 100
          then_steps:
            - id: step_discount
              activity: ApplyDiscount
      - id: step_receipt
        activity: FormatReceipt
        is_output: true
      - id: step_email
        activity: SendReceiptEmail
        async: true
        input: [customer, total_amount]
"""


def _checkout(mode, tmp_path, sent):
    e = OctopusLiveEngine(engine=mode)
    # The route's input_model and output_model, as @engine.model() registers them.
    e.model()(CheckoutRequest)
    e.model("Receipt")(Receipt)

    @e.activity("NormalizeCart")
    def normalize_cart(req: CheckoutRequest) -> NormalizedCart:
        return NormalizedCart(normalized_items=[
            NormalizedLine(**i.model_dump(), line_total=round(i.quantity * i.unit_price, 2)) for i in req.items])

    @e.activity("ReserveLine")
    def reserve_line(inp: ReserveInput) -> Reservation:
        if inp.line.sku == "OUT-OF-STOCK":
            raise RuntimeError(f"{inp.line.sku} is out of stock")
        return Reservation(reservation_id=f"R-{inp.index}-{inp.line.sku}")

    @e.activity("CalculateOrderTotal")
    async def calculate_order_total(data: OrderTotalsInput) -> OrderTotals:
        subtotal = sum((Decimal(str(line.line_total)) for line in data.normalized_items), Decimal("0"))
        tax = (subtotal * data.tax_rate).quantize(Decimal("0.01"))
        return OrderTotals(subtotal=subtotal, tax_amount=tax, total_amount=subtotal + tax,
                           currency=data.currency, computed_at=datetime(2026, 12, 15, 9, 30, tzinfo=timezone.utc))

    @e.activity("ApplyDiscount")
    def apply_discount(d: DiscountInput) -> Discounted:
        discount = (d.total_amount * Decimal("0.10")).quantize(Decimal("0.01"))
        return Discounted(discount=discount, total_amount=d.total_amount - discount)

    @e.activity("FormatReceipt")
    async def format_receipt(r: ReceiptInput) -> Receipt:
        return Receipt(
            order_ref=r.job_id, email=r.customer.email, reserved=len(r.reservations.succeeded),
            not_reserved=[f.item.sku for f in r.reservations.failed], total=r.total_amount,
            discount=r.discount, currency=r.currency, computed_at=r.computed_at,
            types={"total_amount": type(r.total_amount).__name__, "computed_at": type(r.computed_at).__name__,
                   "currency": type(r.currency).__name__, "line": type(r.normalized_items[0]).__name__})

    @e.activity("SendReceiptEmail")
    def send_receipt_email(m: EmailInput) -> Dict[str, Any]:
        sent.append(m)
        return {"emailed": m.customer.email}

    path = tmp_path / "checkout.yaml"
    path.write_text(CHECKOUT)
    e.load_blueprint_file(str(path))
    return e, TestClient(e.create_api_app())


SMALL = {"customer": {"id": "c1", "email": "ada@example.com"},
         "items": [{"sku": "A", "name": "Pen", "quantity": 2, "unit_price": 1.5},
                   {"quantity": 1, "unit_price": 4.0}]}
BIG = {"customer": {"id": "c2", "email": "grace@example.com"}, "currency": "EUR",
       "items": [{"sku": "B", "name": "Desk", "quantity": 1, "unit_price": 120.0},
                 {"sku": "OUT-OF-STOCK", "name": "Lamp", "quantity": 1, "unit_price": 30.0}]}


def _wait_for(cond):
    for _ in range(100):
        if cond():
            return True
        time.sleep(0.05)
    return False


@pytest.mark.parametrize("mode", ENGINES)
def test_each_typed_output_feeds_the_next_typed_input(mode, tmp_path):
    sent = []
    e, client = _checkout(mode, tmp_path, sent)

    res = client.post("/api/v1/checkout", json=SMALL)
    assert res.status_code == 200, res.text
    body = res.json()
    # 2 x 1.5 + 1 x 4.0 = 7.00, plus 18% tax; under 100, so no discount.
    assert body["total"] == "8.26" and body["discount"] is None
    assert body["reserved"] == 2 and body["not_reserved"] == []
    # Each step got the values as their types, not as the JSON the job keeps.
    assert body["types"] == {"total_amount": "Decimal", "computed_at": "datetime",
                             "currency": "Currency", "line": "NormalizedLine"}
    assert body["computed_at"] in ("2026-12-15T09:30:00Z", "2026-12-15T09:30:00+00:00")
    assert body["order_ref"] == res.headers["X-Job-ID"]

    # The job keeps JSON values.
    state = asyncio.run(e.get_execution_state(res.headers["X-Job-ID"]))
    assert state.data["total_amount"] == "8.26"
    assert isinstance(state.data["normalized_items"][0], dict)

    res = client.post("/api/v1/checkout", json=BIG)
    assert res.status_code == 200, res.text
    body = res.json()
    # The condition read the stored "177.00" as a number, and the discount's
    # total_amount replaced the earlier one.
    assert body["discount"] == "17.70" and body["total"] == "159.30"
    # The loop's collect field reads as a model.
    assert body["reserved"] == 1 and body["not_reserved"] == ["OUT-OF-STOCK"]
    assert body["currency"] == "EUR"

    # The background step got its `input` fields, typed.
    assert _wait_for(lambda: len(sent) == 2), sent
    assert all(isinstance(m.total_amount, Decimal) and m.job_id for m in sent)


@pytest.mark.parametrize("mode", ENGINES)
def test_the_route_input_model_still_refuses_a_bad_request(mode, tmp_path):
    _, client = _checkout(mode, tmp_path, [])
    res = client.post("/api/v1/checkout", json={"customer": {"id": "c", "email": "e"}, "items": [{"sku": "Z"}]})
    assert res.status_code == 422


# --- when the data doesn't fit -----------------------------------------

class Line(BaseModel):
    line_total: float


class TotalsInput(BaseModel):
    normalized_items: List[Line]


class Card(BaseModel):
    card_number: int


def _serve(mode, tmp_path, steps, activities):
    e = OctopusLiveEngine(engine=mode)
    for name, fn in activities.items():
        e.register_activity(name, fn)
    path = tmp_path / "wf.yaml"
    path.write_text('workflow_name: wf\nversion: "1.0.0"\napi:\n  - route: /api/v1/wf\n    method: POST\n'
                    '    steps:\n' + steps)
    e.load_blueprint_file(str(path))
    return TestClient(e.create_api_app())


@pytest.mark.parametrize("mode", ENGINES)
def test_data_that_does_not_fit_is_a_422_that_is_not_retried(mode, tmp_path):
    calls = []

    def broken(data: Dict[str, Any]) -> Dict[str, Any]:
        return {"normalized_items": [{"line_total": "two"}]}

    def totals(t: TotalsInput) -> Dict[str, Any]:
        calls.append(t)
        return {"total": sum(line.line_total for line in t.normalized_items)}

    attempts = []
    wrapped = typed_activity(totals)

    def counted(payload):
        attempts.append(1)
        return wrapped(payload)

    client = _serve(mode, tmp_path, """      - id: s1
        activity: Broken
      - id: s2
        activity: Totals
        retry_policy:
          max_attempts: 3
          initial_interval_ms: 10
""", {"Broken": broken, "Totals": counted})
    res = client.post("/api/v1/wf", json={})
    assert res.status_code == 422, res.text
    assert len(attempts) == 1 and calls == []
    detail = res.json()["detail"]
    assert "totals: the data doesn't fit TotalsInput: normalized_items.0.line_total" in detail


@pytest.mark.parametrize("mode", ENGINES)
def test_the_error_names_the_field_never_its_value(mode, tmp_path):
    def last4(c: Card) -> Dict[str, Any]:
        return {"last4": str(c.card_number)[-4:]}

    client = _serve(mode, tmp_path, "      - id: s1\n        activity: Last4\n", {"Last4": last4})
    res = client.post("/api/v1/wf", json={"card_number": "4111 1111 1111 1111"})
    assert res.status_code == 422
    assert "card_number" in res.text and "4111" not in res.text


@pytest.mark.parametrize("mode", ENGINES)
def test_an_exceptions_entry_can_map_the_input_error(mode, tmp_path):
    def last4(c: Card) -> Dict[str, Any]:
        return {"last4": str(c.card_number)[-4:]}

    client = _serve(mode, tmp_path, """      - id: s1
        activity: Last4
        exceptions:
          - exception: ActivityInputError
            code: 400
            message: Send a card number
""", {"Last4": last4})
    res = client.post("/api/v1/wf", json={"card_number": "nope"})
    assert res.status_code == 400 and res.json()["detail"] == "Send a card number"


# --- which data a model gets -------------------------------------------

class Strict(BaseModel):
    model_config = ConfigDict(extra="forbid")
    name: str


class Everything(BaseModel):
    model_config = ConfigDict(extra="allow")
    name: str


@pytest.mark.parametrize("mode", ENGINES)
def test_a_strict_model_gets_only_its_fields(mode, tmp_path):
    # The job also has job_id, client_ip and client_host, which a strict model
    # would refuse.
    def hello(s: Strict) -> Dict[str, Any]:
        return {"hello": s.name}

    client = _serve(mode, tmp_path, "      - id: s1\n        activity: Hello\n        is_output: true\n",
                    {"Hello": hello})
    res = client.post("/api/v1/wf", json={"name": "Ada", "other": 1})
    assert res.status_code == 200 and res.json() == {"hello": "Ada"}


@pytest.mark.parametrize("mode", ENGINES)
def test_a_model_with_extra_allow_gets_all_the_data(mode, tmp_path):
    seen = {}

    def hello(s: Everything) -> Dict[str, Any]:
        seen.update(s.model_extra or {})
        return {"hello": s.name}

    client = _serve(mode, tmp_path, "      - id: s1\n        activity: Hello\n", {"Hello": hello})
    assert client.post("/api/v1/wf", json={"name": "Ada", "other": 1}).status_code == 200
    assert seen["other"] == 1 and "job_id" in seen


# --- registration -------------------------------------------------------

def test_untyped_and_dict_activities_are_registered_as_they_are():
    def plain(payload):
        return payload

    def as_dict(payload: Dict[str, Any]) -> Dict[str, Any]:
        return payload

    assert typed_activity(plain) is plain
    assert typed_activity(as_dict) is as_dict


def test_a_typed_async_activity_stays_async():
    async def act(c: Card) -> Card:
        return c

    wrapped = typed_activity(act)
    assert asyncio.iscoroutinefunction(wrapped)
    assert asyncio.run(wrapped({"card_number": "42", "job_id": "j"})) == {"card_number": 42}
    assert typed_activity(wrapped) is wrapped


def test_an_output_model_alone_is_dumped():
    def act(payload: Dict[str, Any]) -> Card:
        return Card(card_number=payload["n"])

    assert typed_activity(act)({"n": 7}) == {"card_number": 7}


def test_the_input_error_is_a_value_error_with_status_422():
    def act(c: Card) -> Dict[str, Any]:
        return {}

    with pytest.raises(ActivityInputError) as info:
        typed_activity(act)({"card_number": "x"})
    assert isinstance(info.value, ValueError) and info.value.status_code == 422


@pytest.mark.parametrize("mode", ENGINES)
def test_bare_decorators_use_the_function_and_class_names(mode):
    e = OctopusLiveEngine(engine=mode)

    @e.model
    class CartItem(BaseModel):
        sku: str

    @e.model("CartLine")
    class Other(BaseModel):
        sku: str

    @e.activity
    def double(c: Card) -> Dict[str, Any]:
        return {"double": c.card_number * 2}

    assert e.get_model("CartItem") is CartItem and e.get_model("CartLine") is Other
    assert double.__name__ == "double"  # the decorator returns the function itself
    assert asyncio.run(e.activity_executor.execute_activity("double", {"card_number": "21"})) == {"double": 42}


@pytest.mark.parametrize("mode", ENGINES)
def test_typed_methods_of_a_registered_instance(mode):
    class Activities:
        def triple(self, c: Card) -> Card:
            return Card(card_number=c.card_number * 3)

    e = OctopusLiveEngine(engine=mode)
    e.register_activities(Activities())
    assert asyncio.run(e.activity_executor.execute_activity("triple", {"card_number": "2"})) == {"card_number": 6}
