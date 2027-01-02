# Jelly

Icons of [Jelly](https://madeofjelly.com) by Minwook Shin, from commit `f81314d` of
[its repository](https://github.com/minwookshin/madeofjelly). Their license is in
`LICENSE`. `square`, `rectangle-horizontal` and `rectangle-vertical` aren't from
Jelly; they are drawn to match.

`scripts/jelly-icons.py` makes these files, so don't edit them. Each has the name
of the Lucide icon it replaces, and `src/icons.rs` loads it instead. An icon that
isn't here is still Lucide's.

To add or change one, edit the list in the script and run it:

```sh
git clone --depth 1 https://github.com/minwookshin/madeofjelly /tmp/jelly
scripts/jelly-icons.py /tmp/jelly
```
