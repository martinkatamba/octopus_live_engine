"""
An order whose card can be declined, for the visualizer's export suite: a
declined card fails `charge_card`, and the stock `reserve_stock` reserved is
released (the job rolls back).
"""

import os
import uuid
from typing import Any, Dict

from octopus_live import LiveEngine

engine = LiveEngine()


@engine.activity("ReserveStock")
def reserve_stock(payload: Dict[str, Any]) -> Dict[str, Any]:
    return {"reservation_id": f"res_{uuid.uuid4().hex[:8]}"}


@engine.activity("ReleaseStock")
def release_stock(payload: Dict[str, Any]) -> Dict[str, Any]:
    return {"released": True}


@engine.activity("ChargeCard")
def charge_card(payload: Dict[str, Any]) -> Dict[str, Any]:
    if payload.get("card") == "declined":
        raise ValueError("The card was declined")
    return {"charged": True}


@engine.activity("ConfirmOrder")
def confirm_order(payload: Dict[str, Any]) -> Dict[str, Any]:
    return {"order_id": f"ord_{uuid.uuid4().hex[:8]}", "status": "CONFIRMED"}


engine.load_blueprint_file(os.path.join(os.path.dirname(__file__), "export_workflow.yaml"))
app = engine.get_fastapi_app(title="OCTOPUS Order Export Example", version="1.0.0")

if __name__ == "__main__":
    import argparse

    import uvicorn

    parser = argparse.ArgumentParser()
    parser.add_argument("--port", type=int, default=int(os.getenv("PORT", "8000")))
    args = parser.parse_args()
    print(f"🎨 Live Visualizer: http://localhost:{args.port}/visualizer?domain=order_export_service")
    uvicorn.run(app, host="127.0.0.1", port=args.port)
