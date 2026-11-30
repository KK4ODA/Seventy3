import sys
src = open(sys.argv[1], encoding="latin-1").read().split("\n")
out, i = [], 0
while i < len(src):
    if src[i].strip() == "PORT" or src[i].strip().startswith("PORT "):
        # skip the function that follows: up to the brace that closes it
        i += 1
        depth, started = 0, False
        while i < len(src):
            depth += src[i].count("{") - src[i].count("}")
            if "{" in src[i]:
                started = True
            i += 1
            if started and depth == 0:
                break
        continue
    out.append(src[i])
    i += 1
open(sys.argv[2], "w", encoding="latin-1").write("\n".join(out))
