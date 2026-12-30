# Inputs and output equivalence

The label is a target size. The generated projects differ in physical line count and package
topology. Both roots contain separate copies in single. The split tree feeds both source and
library routes.

## 5k

| Shape | Lines | Business | Glue | Files | Bytes | Packages | Edges |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| single | 13,710 | 5,877 | 1,956 | 72 | 361,996 | 2 | 0 |
| split | 6,941 | 5,877 | 1,064 | 43 | 183,399 | 5 | 6 |

| Edit | Game checksum | Game broad | Viewer checksum | Viewer broad | Changed pair members |
| --- | ---: | ---: | ---: | ---: | ---: |
| base | 471001068 | 3285080179 | 471001068 | 3285080180 | baseline |
| leaf | 470998507 | 3285080371 | 470998507 | 3285080372 | inventory unit.kimpl unit.kmeta |
| private | 471001068 | 3285080195 | 471001068 | 3285080196 | rules unit.kimpl unit.kmeta · combat unit.kimpl unit.kmeta · inventory unit.kimpl unit.kmeta |

| Layout | Root | Modules | Functions | Generic bodies | Words | Base KAPP bytes | Leaf bytes | Private bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| single | game | 66 | 934 | 302 | 39,650 | 280,649 | 280,649 | 280,647 |
| single | viewer | 66 | 934 | 302 | 39,650 | 280,634 | 280,634 | 280,632 |
| split | game | 71 | 934 | 302 | 39,650 | 278,505 | 278,505 | 278,489 |
| split | viewer | 71 | 934 | 302 | 39,650 | 278,239 | 278,239 | 278,223 |
| pairs | game | 71 | 934 | 302 | 39,650 | 279,635 | 279,635 | 279,611 |
| pairs | viewer | 71 | 934 | 302 | 39,650 | 279,831 | 279,831 | 279,806 |

## 100k

| Shape | Lines | Business | Glue | Files | Bytes | Packages | Edges |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| single | 197,320 | 97,487 | 2,346 | 498 | 6,301,702 | 2 | 0 |
| split | 98,749 | 97,487 | 1,262 | 257 | 3,153,336 | 5 | 6 |

| Edit | Game checksum | Game broad | Viewer checksum | Viewer broad | Changed pair members |
| --- | ---: | ---: | ---: | ---: | ---: |
| base | 976577927 | 59873961903 | 976577927 | 59873961904 | baseline |
| leaf | 976572290 | 59873960559 | 976572290 | 59873960560 | combat unit.kimpl unit.kmeta |
| private | 976577927 | 59873961919 | 976577927 | 59873961920 | rules unit.kimpl unit.kmeta · combat unit.kimpl unit.kmeta · inventory unit.kimpl unit.kmeta |

| Layout | Root | Modules | Functions | Generic bodies | Words | Base KAPP bytes | Leaf bytes | Private bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| single | game | 279 | 7,429 | 860 | 525,985 | 2,895,979 | 2,895,978 | 2,895,971 |
| single | viewer | 279 | 7,429 | 860 | 525,985 | 2,894,573 | 2,894,572 | 2,894,565 |
| split | game | 285 | 7,429 | 860 | 525,985 | 2,719,889 | 2,719,890 | 2,719,864 |
| split | viewer | 285 | 7,429 | 860 | 525,985 | 2,719,888 | 2,719,889 | 2,719,863 |
| pairs | game | 285 | 7,429 | 860 | 525,985 | 2,723,026 | 2,723,026 | 2,723,021 |
| pairs | viewer | 285 | 7,429 | 860 | 525,985 | 2,722,827 | 2,722,827 | 2,722,822 |

## 1m

| Shape | Lines | Business | Glue | Files | Bytes | Packages | Edges |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| single | 2,007,548 | 1,000,592 | 6,364 | 4,820 | 65,378,098 | 2 | 0 |
| split | 1,003,882 | 1,000,592 | 3,290 | 2,437 | 32,691,800 | 5 | 6 |

| Edit | Game checksum | Game broad | Viewer checksum | Viewer broad | Changed pair members |
| --- | ---: | ---: | ---: | ---: | ---: |
| base | 1526563063 | 563366227646 | 1526563063 | 563366227647 | baseline |
| leaf | 1526491890 | 563366242681 | 1526491890 | 563366242682 | inventory unit.kimpl unit.kmeta |
| private | 1526563063 | 563366227662 | 1526563063 | 563366227663 | rules unit.kimpl unit.kmeta · combat unit.kimpl unit.kmeta · inventory unit.kimpl unit.kmeta |

| Layout | Root | Modules | Functions | Generic bodies | Words | Base KAPP bytes | Leaf bytes | Private bytes |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| single | game | 2,440 | 71,507 | 6,430 | 5,319,914 | 28,794,099 | 28,794,099 | 28,794,096 |
| single | viewer | 2,440 | 71,507 | 6,430 | 5,319,914 | 28,792,287 | 28,792,287 | 28,792,284 |
| split | game | 2,465 | 71,507 | 6,430 | 5,319,914 | 27,198,980 | 27,198,981 | 27,198,981 |
| split | viewer | 2,465 | 71,507 | 6,430 | 5,319,914 | 27,196,742 | 27,196,743 | 27,196,743 |
| pairs | game | 2,465 | 71,507 | 6,430 | 5,319,914 | 27,052,764 | 27,052,764 | 27,052,742 |
| pairs | viewer | 2,465 | 71,507 | 6,430 | 5,319,914 | 27,053,127 | 27,053,127 | 27,053,105 |
