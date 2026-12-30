# Projected edits and fallback

Each row gives game / viewer counts. A dot means the metric was absent. The absent control removes
the old managed KAPP on a private copy, leaving body histories, manifests and claims. It can
affect session restoration too. It does not implement the deferred admission proposal. The checks
cover delivery equivalence and observed work, with no time or win-rate inference.

## 5k

| Case | Old admissions | Dependency checks | Changed | Reused | Body checks | Compact emitted | Verification slots | Result |
|---|---|---|---|---|---|---|---|---|
| private-forced | · / · | · / · | · / · | · / · | 959 / 959 | 934 / 934 | 2,067 / 2,067 | equal SHA and VM |
| private-intact | 1 / 1 | 1 / 1 | 1 / 1 | 933 / 933 | 887 / 887 | 1 / 1 | 2,067 / 2,067 | equal SHA and VM |
| private-absent | · / · | · / · | · / · | · / · | 876 / 875 | 934 / 934 | 2,067 / 2,067 | equal SHA and VM |
| leaf-forced | · / · | · / · | · / · | · / · | 959 / 959 | 934 / 934 | 2,067 / 2,067 | equal SHA and VM |
| leaf-intact | 1 / 1 | 1 / 1 | 1 / 1 | 933 / 933 | 915 / 915 | 1 / 1 | 2,067 / 2,067 | equal SHA and VM |
| leaf-absent | · / · | · / · | · / · | · / · | 876 / 875 | 934 / 934 | 2,067 / 2,067 | equal SHA and VM |
| mixed-forced | · / · | · / · | · / · | · / · | 959 / 959 | 934 / 934 | 2,067 / 2,067 | equal SHA and VM |
| mixed-intact | 1 / 1 | 1 / 1 | 2 / 2 | 932 / 932 | 915 / 915 | 2 / 2 | 2,067 / 2,067 | equal SHA and VM |
| mixed-absent | · / · | · / · | · / · | · / · | 877 / 875 | 934 / 934 | 2,067 / 2,067 | equal SHA and VM |
| siblings-forced | · / · | · / · | · / · | · / · | 959 / 959 | 934 / 934 | 2,067 / 2,067 | equal SHA and VM |
| siblings-intact | 1 / 1 | 1 / 1 | · / · | · / · | 1,882 / 1,882 | 934 / 934 | 3,001 / 3,001 | equal SHA and VM |
| siblings-absent | · / · | · / · | · / · | · / · | 877 / 875 | 934 / 934 | 2,067 / 2,067 | equal SHA and VM |
| gap-forced | · / · | · / · | · / · | · / · | 959 / 959 | 934 / 934 | 2,067 / 2,067 | equal SHA and VM |
| gap-intact | 1 / 1 | 1 / 1 | · / · | · / · | 1,846 / 1,846 | 934 / 934 | 3,001 / 3,001 | equal SHA and VM |
| gap-absent | · / · | · / · | · / · | · / · | 876 / 875 | 934 / 934 | 2,067 / 2,067 | equal SHA and VM |
| demand-forced | · / · | · / · | · / · | · / · | 959 / 959 | 935 / 935 | 2,068 / 2,068 | equal SHA and VM |
| demand-intact | 1 / 1 | 1 / 1 | · / · | · / · | 1,846 / 1,846 | 935 / 935 | 3,002 / 3,002 | equal SHA and VM |
| demand-absent | · / · | · / · | · / · | · / · | 876 / 876 | 935 / 935 | 2,068 / 2,068 | equal SHA and VM |
| reject-forced | · / · | · / · | · / · | · / · | 959 / 959 | · / · | 1,133 / 1,133 | same errors |
| reject-intact | 1 / 1 | 1 / 1 | · / · | · / · | 1,874 / 1,874 | · / · | 2,067 / 2,067 | same errors, prior outputs ran |
| sibling-errors-forced | · / · | · / · | · / · | · / · | 959 / 959 | · / · | 1,133 / 1,133 | same errors |
| sibling-errors-intact | 1 / 1 | 1 / 1 | · / · | · / · | 1,882 / 1,882 | · / · | 2,067 / 2,067 | same errors, prior outputs ran |

## 100k

| Case | Old admissions | Dependency checks | Changed | Reused | Body checks | Compact emitted | Verification slots | Result |
|---|---|---|---|---|---|---|---|---|
| private-forced | · / · | · / · | · / · | · / · | 5,312 / 5,312 | 7,429 / 7,429 | 8,562 / 8,562 | equal SHA and VM |
| private-intact | 1 / 1 | 1 / 1 | 1 / 1 | 7,428 / 7,428 | 924 / 924 | 1 / 1 | 8,562 / 8,562 | equal SHA and VM |
| private-absent | · / · | · / · | · / · | · / · | 1,988 / 1,987 | 7,429 / 7,429 | 8,562 / 8,562 | equal SHA and VM |
| leaf-forced | · / · | · / · | · / · | · / · | 5,312 / 5,312 | 7,429 / 7,429 | 8,562 / 8,562 | equal SHA and VM |
| leaf-intact | 1 / 1 | 1 / 1 | 1 / 1 | 7,428 / 7,428 | 3,336 / 3,336 | 1 / 1 | 8,562 / 8,562 | equal SHA and VM |
| leaf-absent | · / · | · / · | · / · | · / · | 1,988 / 1,987 | 7,429 / 7,429 | 8,562 / 8,562 | equal SHA and VM |
| mixed-forced | · / · | · / · | · / · | · / · | 5,312 / 5,312 | 7,429 / 7,429 | 8,562 / 8,562 | equal SHA and VM |
| mixed-intact | 1 / 1 | 1 / 1 | 2 / 2 | 7,427 / 7,427 | 3,336 / 3,336 | 2 / 2 | 8,562 / 8,562 | equal SHA and VM |
| mixed-absent | · / · | · / · | · / · | · / · | 1,989 / 1,987 | 7,429 / 7,429 | 8,562 / 8,562 | equal SHA and VM |
| siblings-forced | · / · | · / · | · / · | · / · | 5,312 / 5,312 | 7,429 / 7,429 | 8,562 / 8,562 | equal SHA and VM |
| siblings-intact | 1 / 1 | 1 / 1 | · / · | · / · | 8,648 / 8,648 | 7,429 / 7,429 | 15,991 / 15,991 | equal SHA and VM |
| siblings-absent | · / · | · / · | · / · | · / · | 1,989 / 1,987 | 7,429 / 7,429 | 8,562 / 8,562 | equal SHA and VM |
| gap-forced | · / · | · / · | · / · | · / · | 5,312 / 5,312 | 7,429 / 7,429 | 8,562 / 8,562 | equal SHA and VM |
| gap-intact | 1 / 1 | 1 / 1 | · / · | · / · | 6,236 / 6,236 | 7,429 / 7,429 | 15,991 / 15,991 | equal SHA and VM |
| gap-absent | · / · | · / · | · / · | · / · | 1,988 / 1,987 | 7,429 / 7,429 | 8,562 / 8,562 | equal SHA and VM |
| demand-forced | · / · | · / · | · / · | · / · | 5,312 / 5,312 | 7,430 / 7,430 | 8,563 / 8,563 | equal SHA and VM |
| demand-intact | 1 / 1 | 1 / 1 | · / · | · / · | 6,236 / 6,236 | 7,430 / 7,430 | 15,992 / 15,992 | equal SHA and VM |
| demand-absent | · / · | · / · | · / · | · / · | 1,988 / 1,988 | 7,430 / 7,430 | 8,563 / 8,563 | equal SHA and VM |
| reject-forced | · / · | · / · | · / · | · / · | 5,312 / 5,312 | · / · | 1,133 / 1,133 | same errors |
| reject-intact | 1 / 1 | 1 / 1 | · / · | · / · | 8,648 / 8,648 | · / · | 8,562 / 8,562 | same errors, prior outputs ran |
| sibling-errors-forced | · / · | · / · | · / · | · / · | 5,312 / 5,312 | · / · | 1,133 / 1,133 | same errors |
| sibling-errors-intact | 1 / 1 | 1 / 1 | · / · | · / · | 8,648 / 8,648 | · / · | 8,562 / 8,562 | same errors, prior outputs ran |

## 1m

| Case | Old admissions | Dependency checks | Changed | Reused | Body checks | Compact emitted | Verification slots | Result |
|---|---|---|---|---|---|---|---|---|
| siblings-forced | · / · | · / · | · / · | · / · | 48,304 / 48,304 | 71,507 / 71,507 | 72,640 / 72,640 | equal SHA and VM |
| siblings-intact | 1 / 1 | 1 / 1 | · / · | · / · | 75,331 / 75,331 | 71,507 / 71,507 | 144,147 / 144,147 | equal SHA and VM |
| siblings-absent | · / · | · / · | · / · | · / · | 44,208 / 44,200 | 71,507 / 71,507 | 72,640 / 72,640 | equal SHA and VM |
| gap-forced | · / · | · / · | · / · | · / · | 48,304 / 48,304 | 71,507 / 71,507 | 72,640 / 72,640 | equal SHA and VM |
| gap-intact | 1 / 1 | 1 / 1 | · / · | · / · | 49,621 / 49,621 | 71,507 / 71,507 | 144,147 / 144,147 | equal SHA and VM |
| gap-absent | · / · | · / · | · / · | · / · | 44,208 / 44,200 | 71,507 / 71,507 | 72,640 / 72,640 | equal SHA and VM |
