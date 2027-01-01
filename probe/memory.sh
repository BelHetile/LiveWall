#!/bin/bash
# What the switch of the allocator does on this macOS, whether it reaches the app, and what it saves there.
source probe/common.sh
prepare
bash probe/make.sh || exit 1
cat > "$run/relief.c" <<'EOF'
#include <mach/mach.h>
#include <malloc/malloc.h>
#include <pthread.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <dlfcn.h>
static double size(void) { task_vm_info_data_t i; mach_msg_type_number_t n = TASK_VM_INFO_COUNT; task_info(mach_task_self(), TASK_VM_INFO, (task_info_t)&i, &n); return i.phys_footprint / 1048576.0; }
static void *other(void *p) { size_t each = (size_t)p; void *all[3]; for (int i = 0; i < 3; i++) { all[i] = malloc(each); memset(all[i], 7, each); } for (int i = 0; i < 3; i++) free(all[i]); return NULL; }
int main(int argc, char **argv) {
  const char *how = argv[1]; size_t each = strtoul(argv[2], 0, 10) * 1048576;
  double begin = size(); int background = argc > 3;
  if (background) { pthread_t t; pthread_create(&t, NULL, other, (void *)each); pthread_join(t, NULL); } else other((void *)each);
  double freed = size(); size_t said = 0;
  if (!strcmp(how, "all")) said = malloc_zone_pressure_relief(NULL, 0);
  if (!strcmp(how, "default")) said = malloc_zone_pressure_relief(malloc_default_zone(), 0);
  if (!strcmp(how, "goal")) said = malloc_zone_pressure_relief(NULL, 1 << 30);
  if (!strcmp(how, "twice")) { malloc_zone_pressure_relief(NULL, 0); said = malloc_zone_pressure_relief(NULL, 0); }
  if (!strcmp(how, "event")) { void (*f)(unsigned long) = dlsym(RTLD_DEFAULT, "malloc_memory_event_handler"); if (f) { f(2); f(4); said = 1; } }
  if (!strcmp(how, "small")) { for (int i = 0; i < 200; i++) { void *p = malloc(300000); memset(p, 1, 300000); free(p); } }
  if (!strcmp(how, "big")) { void *p = malloc(200 << 20); free(p); }
  if (!strcmp(how, "sleep")) sleep(8);
  usleep(300000);
  printf("%-8s %zu MB%s: begin %.1f, freed %.1f, after %.1f MB, returned %zu\n", how, each >> 20, background ? " in a thread" : "", begin, freed, size(), said);
}
EOF
clang -O1 "$run/relief.c" -o "$run/relief" 2>&1 | grep error
sw_vers | tr '\n' ' '; echo
for each in 3 24; do for how in nothing all sleep; do "$run/relief" $how $each; echo "   switched off: $(MallocLargeCache=0 "$run/relief" $how $each)"; done; done
size() { footprint -p "$(pid)" 2>/dev/null | grep -m1 -oE 'Footprint: [0-9.]+ [KMG]B' | sed 's/Footprint: //'; }
parts() { vmmap --summary "$(pid)" 2>/dev/null | awk '/^(CoreAnimation|IOSurface|Malloc Large|MALLOC_LARGE|Malloc Small|MALLOC_SMALL|Image IO|CG image)/ {n=$1; for (i=2;i<=NF && $i !~ /^[0-9]/;i++) n=n" "$i; if ($(i+2) != "0K") printf "%s %s; ", n, $(i+2)}'; echo; }
mkdir -p "$run/without"; rm -rf "$run/without/LiveWall.app"; ditto "$run/fixed/LiveWall.app" "$run/without/LiveWall.app"
plutil -remove LSEnvironment "$run/without/LiveWall.app/Contents/Info.plist"; codesign --force --sign - "$run/without/LiveWall.app" 2>&1 | grep -v replacing
for one in without fixed without fixed; do
  use $one; fresh; start; sleep 2; echo "$one: switch '$(ps eww -p "$(pid)" | grep -o 'MallocLargeCache=[^ ]*')'"
  ctl settings set '{"optimize_on_import":false,"transition":{"kind":"none"},"scenes":{"listen":false},"muted":true,"open_library_at_launch":false,"pause_when_maximized":false,"stop_after_seconds":0}' >/dev/null
  ctl library add "$run"/green.png "$run"/busy.mp4 "$run/anim.gif" >/dev/null; sleep 4
  for item in green busy anim; do ctl apply --item "$(titled $item)" --target default >/dev/null; sleep 4; echo "  $item: $(size) $(parts)"; done
  open "$app"; sleep 5; echo "  window: $(size) $(parts)"; press 'click (first button of window 1 of process "LiveWall" whose subrole is "AXCloseButton")' >/dev/null; sleep 4; echo "  closed: $(size) $(parts)"
  stop
done
