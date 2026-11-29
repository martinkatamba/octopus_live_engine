"""The branching promo's demo API: the loans blueprint on octopus-live-wire."""
import os

from octopus_live import LiveEngine

# Made-up credit scores for the demo applicants.
SCORES = {"Ada": 760, "Ben": 620, "Cy": 430}


class Activities:
    @staticmethod
    def CreditScore(payload: dict) -> dict:
        return {"credit_score": SCORES.get(payload.get("applicant"), 650)}

    @staticmethod
    def ApproveLoan(payload: dict) -> dict:
        return {"decision": "APPROVED"}

    @staticmethod
    def DeclineLoan(payload: dict) -> dict:
        return {"decision": "DECLINED"}

    @staticmethod
    def SendToUnderwriter(payload: dict) -> dict:
        return {"decision": "IN_REVIEW", "assigned_to": "underwriting team"}

    @staticmethod
    def NotifyApplicant(payload: dict) -> dict:
        return {"applicant": payload.get("applicant"), "decision": payload.get("decision"), "notified": True}


engine = LiveEngine.from_yaml(os.path.join(os.path.dirname(__file__), "loans.yaml"), activity_instance=Activities())
app = engine.create_api_app(title="Loans API")
