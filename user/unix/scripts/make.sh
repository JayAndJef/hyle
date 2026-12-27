# make: a project of several files, building only what changed, -j, pattern rules, variables, functions, and recipes that fail.

unset MAKEFLAGS MAKELEVEL
mkdir -p project/src && cd project || exit
printf 'title: One\nbody of one\n' > src/one.txt; printf 'title: Two\nbody of two\n' > src/two.txt
printf 'title: Three\nbody of three\n' > src/three.txt; echo "the head" > head.inc
cat > Makefile <<'END'
SOURCES := $(sort $(wildcard src/*.txt))
PAGES := $(SOURCES:src/%.txt=out/%.page)
SHELL = /bin/bash
TITLE ?= A book
define frame
@echo "making $@ from $(notdir $^)"
@{ cat head.inc; $(1); } > $@
endef

all: out/book
out/book: $(PAGES) out/index
	@echo "making $@ from $(words $^) parts"
	@cat out/index $(PAGES) > $@
out/index: $(PAGES) | out
	$(call frame,echo "$(TITLE)"; grep -h '^title' $(PAGES) | cut -d' ' -f2)
out/%.page: src/%.txt head.inc | out
	$(call frame,tr a-z A-Z < $<)
out:
	@echo "making the folder"
	@mkdir -p $@
check: all
	@grep -c TITLE out/book
	test -s out/book
clean:
	rm -rf out
.PHONY: all check clean
END
# The times of files are set by hand, so that no test depends on how fast the computer is.
old() { find . -type f -exec touch -d "$1" {} +; }
echo "-- the first time"; make; echo "code $?"; cat out/book | head -n 5; cksum out/book
echo "-- nothing to do"; make; make -q; echo "-q: $?"
echo "-- one page changed"; old 2020-01-01; touch -d 2021-01-01 src/two.txt; make -q; echo "-q: $?"
make -n | wc -l; make; make
echo "-- the head changed"; old 2020-01-01; touch -d 2021-01-01 head.inc; make | sort
echo "-- a page deleted, and a new one"; rm out/one.page; make; printf 'title: Zero\n' > src/zero.txt
make | tail -n 3
echo "-- one target, a variable, and -B"; make out/two.page; make -B out/two.page; rm out/index
make TITLE="Another book" | tail -n 2; sed -n 2p out/index; rm out/index
TITLE="From outside" make -s > /dev/null; sed -n 2p out/index
echo "-- check and clean"; make check; make clean; ls; make clean
echo "-- with -j4"; make -j4 | sort; echo "code ${PIPESTATUS[0]}"; cksum out/book; make -j4; cd .. || exit

echo "-- recipes that fail"
mkdir fail && cd fail || exit
cat > Makefile <<'END'
all: good bad after
good:
	@echo good
bad:
	@echo "before"; exit 3
	@echo never
after:
	@echo after
ignored:
	-@exit 4
	@echo "goes on"
partial:
	@echo half > $@; false
.DELETE_ON_ERROR:
needs: missing-file
END
make 2>/dev/null; echo "code $?"; make -k 2>/dev/null; echo "code $?"; make ignored 2>/dev/null
echo "code $?"; make partial 2>/dev/null; echo "code $?"; ls partial 2>/dev/null; echo "left over: $?"
make needs 2>/dev/null; echo "code $?"; make nothing 2>/dev/null; echo "code $?"; make -f missing 2>/dev/null
echo "code $?"; make -j3 -k 2>/dev/null | sort; cd .. || exit

echo "-- the language"
mkdir lang sub && cd lang || exit
echo 'included = yes' > more.mk
printf 'all:\n\t@echo "in sub, level $(MAKELEVEL), got $(PASSED)"\n' > ../sub/Makefile
cat > Makefile <<'END'
include more.mk
-include none.mk
late = $(value)
now := $(value)
value = 5
value += 6
list = c a b a
export PASSED = this
ifeq ($(included),yes)
answer = included
else
answer = not included
endif
all: words
	@echo "$(late) [$(now)] $(answer) $(origin PASSED) $(flavor now)"
	@$(MAKE) --no-print-directory -C ../sub
	@echo 'quotes "stay"' $$HOME_NOT_SET $$((6 * 7)); \
	 echo "one shell \
	for two lines"
words:
	@echo $(sort $(list)) - $(words $(list)) $(word 2,$(list)) $(filter a,$(list)) $(filter-out a,$(list))
	@echo $(subst a,A,$(list)) $(patsubst %.c,%.o,x.c y.h) $(addprefix p/,a b) $(basename x/y.tar.gz) $(suffix a.c b.d) $(dir a/b c) $(strip   a   b  )
	@echo $(foreach x,1 2 3,[$(x)]) $(if $(empty),yes,no) $(or $(empty),second) $(shell echo from a shell; exit 0) $(firstword $(list)) $(lastword $(list))
	$(info info comes first)
%.up: %.low
	tr a-z A-Z < $< > $@
%.twice: %.up
	cat $< $< > $@
define rule
gen-$(1):
	@echo "generated $(1), target $$@"
endef
$(foreach n,x y,$(eval $(call rule,$(n))))
several: ONE = own value
several:
	@echo "$(ONE)"
END
make; echo small > a.low; make a.twice; cat a.twice; ls; make gen-x gen-y several
make -s value=7 words | wc -l; make value=7 | tail -n 5 | head -n 1
printf 'a:\n\t@echo $(X)\n' | make -f - X=stdin a
printf '.RECIPEPREFIX = >\nall: ; @echo "in one line"\nb:\n> @echo prefix\n' | make -f - all b
printf '.ONESHELL:\na:\n\t@x=5\n\techo "one shell: $$x"\n' | make -f - a; make --eval='z: ; @echo eval' z
