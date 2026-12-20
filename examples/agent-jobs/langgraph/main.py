import json
import sys
from typing import TypedDict

from langgraph.graph import END, START, StateGraph


class State(TypedDict, total=False):
    text: str
    category: str


def normalize(state: State) -> State:
    return {"text": state["text"].strip().lower()}


def classify(state: State) -> State:
    text = state["text"]
    category = "bug" if "error" in text or "bug" in text else "idea"
    return {"category": category}


builder = StateGraph(State)
builder.add_node("normalize", normalize)
builder.add_node("classify", classify)
builder.add_edge(START, "normalize")
builder.add_edge("normalize", "classify")
builder.add_edge("classify", END)
graph = builder.compile()


def run(value: object) -> dict[str, str]:
    if not isinstance(value, dict) or not isinstance(value.get("text"), str) or not value["text"].strip():
        raise ValueError("expected an object with nonempty text")
    result = graph.invoke({"text": value["text"]})
    return {"text": result["text"], "category": result["category"]}


if __name__ == "__main__":
    try:
        if len(sys.argv) != 2:
            raise ValueError("pass one JSON argument")
        print(json.dumps(run(json.loads(sys.argv[1])), sort_keys=True))
    except (ValueError, TypeError) as error:
        print(str(error), file=sys.stderr)
        sys.exit(2)
