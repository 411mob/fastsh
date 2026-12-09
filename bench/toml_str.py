import json
import sys


def toml_str(s):
    value = json.dumps(s, ensure_ascii=False)
    return "".join(
        f"\\u{ord(char):04x}" if ord(char) <= 0x1F or ord(char) == 0x7F else char
        for char in value
    )


if __name__ == "__main__":
    print(toml_str(sys.argv[1]))
