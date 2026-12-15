import unittest
from diagnostic import union_ns, stage_costs, from_census


class Diagnostics(unittest.TestCase):
    def test_union(self):
        self.assertEqual(union_ns([(1,5),(3,7),(7,9)]), 8)
        with self.assertRaises(ValueError):
            union_ns([(2,1)])

    def test_exclusive(self):
        request = dict(pid=1,id=2,start=1,end=21,required=['map','encode'],absent=['rebuild'])
        outer = dict(pid=1,id=2,name='map',start=2,end=17,cpu=5)
        child = dict(outer,name='encode',start=4,end=9,parent='map')
        second = dict(child,name='header',start=8,end=12)
        for invalid in [[outer], [outer,child,child], [outer,dict(child,pid=2)],
                        [outer,dict(child,cpu=-1)], [outer,dict(child,wait=True)],
                        [outer,child,dict(child,name='rebuild')]]:
            with self.assertRaises(ValueError):
                stage_costs(invalid, request)
        totals = stage_costs([outer,child,second], request)
        self.assertEqual(totals['map'], dict(inclusive=15,exclusive=7))
        self.assertEqual(totals['residual'], 5)
        self.assertEqual(totals['rebuild'], 'absent')

    def test_real_format(self):
        phases = ('rebuild','header','encode','tree_drop','response_drop')
        event = dict(pid=1,id=2,ns=12,bytes=4,**{k:[1,10,1,1,2] for k in phases})
        for bad in [dict(event,pid=2),dict(event,bytes=3),dict(event,ns=9),
                    dict(event,encode=[1,10,1,-1,2])]:
            with self.assertRaises(ValueError):
                from_census(bad,1,2,4)
        self.assertEqual(from_census(event,1,2,4)['residual'],2)
