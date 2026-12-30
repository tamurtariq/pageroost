#include <iostream>
#include <numeric>
#include <vector>

int main() {
    const std::vector<int> values{10, 15, 17};
    const auto total = std::accumulate(values.begin(), values.end(), 0);
    if (total != 42) return 1;
    std::cout << "PASS C++ " << total << '\n';
}
