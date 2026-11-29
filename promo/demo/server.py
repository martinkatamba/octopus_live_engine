"""The promo video's demo API: the orders blueprint on octopus-live-wire."""
import os

from octopus_live import LiveEngine


class PaymentDeclined(Exception):
    pass


class Activities:
    @staticmethod
    def CheckStock(payload: dict) -> dict:
        return {"in_stock": True, "reserved": payload.get("items", [])}

    @staticmethod
    def ReleaseStock(payload: dict) -> dict:
        return {"stock_released": True}

    @staticmethod
    def ChargeCard(payload: dict) -> dict:
        if payload.get("card") == "declined":
            raise PaymentDeclined("card declined by the bank")
        return {"paid": True, "amount": payload.get("amount", 0)}

    @staticmethod
    def RefundPayment(payload: dict) -> dict:
        return {"refunded": True}

    @staticmethod
    def ShipOrder(payload: dict) -> dict:
        return {"order_id": payload.get("order_id"), "status": "SHIPPED", "courier": "DHL Express"}


engine = LiveEngine.from_yaml(os.path.join(os.path.dirname(__file__), "orders.yaml"), activity_instance=Activities())
app = engine.create_api_app(title="Orders API")
